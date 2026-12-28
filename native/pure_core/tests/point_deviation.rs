//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `PointDeviation` bands and statistics: expected values derived by hand.

use narwhal_pure_core::point_deviation::*;

#[test]
fn statistics_of_three_heights() {
    let (bands, s) = summarize(&[3.0, 0.0, 1.0], 0.5, 2.0, f64::INFINITY).unwrap();
    assert_eq!(bands, [BAND_BAD, BAND_GOOD, BAND_FAIR]);
    assert_eq!((s.count, s.min, s.max, s.median), (3, 0.0, 3.0, 1.0));
    assert!((s.mean - 4.0 / 3.0).abs() < 1e-15);
    assert!((s.std_dev * s.std_dev - 14.0 / 9.0).abs() < 1e-14);
}

#[test]
fn limits_are_inclusive_and_ignored_distances_are_not_counted() {
    let (bands, s) = summarize(&[1.0, 2.0, 4.0, 9.0], 1.0, 2.0, 4.0).unwrap();
    assert_eq!(bands, [BAND_GOOD, BAND_FAIR, BAND_BAD, BAND_IGNORED]);
    assert_eq!((s.count, s.max, s.median), (3, 4.0, 2.0));
    let (_, s) = summarize(&[1.0, 2.0, 4.0, 9.0], 1.0, 2.0, f64::INFINITY).unwrap();
    assert_eq!(s.median, 3.0);
    let (_, none) = summarize(&[1.0], 0.0, 0.0, 0.5).unwrap();
    assert_eq!(none, Stats::default());
}

#[test]
fn c_abi_writes_bands_and_statistics_or_nothing() {
    let d = [3.0, 0.0, 1.0];
    let (mut bands, mut stats) = ([9u8; 3], [-1.0; 6]);
    let call = |good: f64, d: &[f64; 3], bands: &mut [u8; 3], stats: &mut [f64; 6]| unsafe {
        narwhal_pure_core_point_deviation_v1(
            d.as_ptr(),
            3,
            good,
            2.0,
            f64::INFINITY,
            bands.as_mut_ptr(),
            stats.as_mut_ptr(),
        )
    };
    assert_eq!(call(f64::NAN, &d, &mut bands, &mut stats), ERR_INVALID);
    assert_eq!(
        call(0.5, &[1.0, -1.0, 0.0], &mut bands, &mut stats),
        ERR_INVALID
    );
    assert_eq!((bands, stats), ([9; 3], [-1.0; 6]));
    assert_eq!(call(0.5, &d, &mut bands, &mut stats), OK);
    assert_eq!(bands, [BAND_BAD, BAND_GOOD, BAND_FAIR]);
    assert_eq!(stats[..3], [3.0, 0.0, 3.0]);
    assert_eq!(stats[4], 1.0);
}
