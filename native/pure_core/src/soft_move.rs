//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `SoftMove` (#1826): control points near a place are moved, the less the farther they are.
//!
//! A control point at the distance `d` from the place, measured straight through space, goes
//! by `falloff(d / radius)` of the move. Degree, knots and weights stay, so the result is a
//! NURBS of the same structure, not a refit. Control points in one spot move alike: a closed
//! curve stays closed and the pole of a sphere stays one point.

type P3 = [f64; 3];

/// How the move fades out between the place (all of it) and the radius (none).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Falloff {
    /// `1 - 3x^2 + 2x^3`: level at both ends.
    #[default]
    Smooth,
    /// `1 - x`.
    Linear,
}

impl Falloff {
    /// The part of the move at `x`: 0 at the place, 1 at the radius.
    pub fn at(self, x: f64) -> f64 {
        // The place is known to about nine digits: what is as good as at the radius stays.
        // Not a number counts as far away.
        if x.is_nan() || x >= 1.0 - 1e-9 {
            return 0.0;
        }
        let x = x.max(0.0);
        match self {
            Falloff::Smooth => 1.0 - x * x * (3.0 - 2.0 * x),
            Falloff::Linear => 1.0 - x,
        }
    }
}

fn distance(h: &[f64], to: P3) -> f64 {
    let d: P3 = std::array::from_fn(|c| h[c] / h[3] - to[c]);
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// The control points `(w*x, w*y, w*z, w)` after the move, and how many of them moved. A
/// radius that is not above 0 moves none.
pub fn moved(cvs: &[f64], place: P3, by: P3, radius: f64, falloff: Falloff) -> (Vec<f64>, usize) {
    let mut out = cvs.to_vec();
    if radius.is_nan() || radius <= 0.0 {
        return (out, 0);
    }
    let mut count = 0;
    for h in out.chunks_exact_mut(4) {
        let part = falloff.at(distance(h, place) / radius);
        let before = [h[0], h[1], h[2]];
        if part > 0.0 {
            (0..3).for_each(|c| h[c] += part * by[c] * h[3]);
        }
        count += usize::from(h[..3] != before);
    }
    (out, count)
}

/// Half the diagonal of the box around the control points: from the middle of a straight
/// line or a flat rectangle, its ends or corners are just that far away.
pub fn reach(cvs: &[f64]) -> f64 {
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for h in cvs.chunks_exact(4) {
        for c in 0..3 {
            (lo[c], hi[c]) = (lo[c].min(h[c] / h[3]), hi[c].max(h[c] / h[3]));
        }
    }
    0.5 * distance(&[hi[0], hi[1], hi[2], 1.0], lo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falloffs() {
        for f in [Falloff::Smooth, Falloff::Linear] {
            assert_eq!([f.at(0.0), f.at(1.0), f.at(7.0)], [1.0, 0.0, 0.0]);
            assert_eq!(f.at(1.0 - 1e-10), 0.0);
            assert!(f.at(1.0 - 1e-6) > 0.0);
            assert_eq!([f.at(-1.0), f.at(f64::NAN)], [1.0, 0.0]);
            assert_eq!(f.at(0.5), 0.5);
        }
        assert_eq!(Falloff::Smooth.at(0.25), 0.84375);
        assert_eq!(Falloff::Linear.at(0.25), 0.75);
    }

    /// Each goes by its own part, measured through space; what is at the radius or beyond
    /// keeps its very numbers.
    #[test]
    fn points_move_by_their_distance() {
        let cvs: Vec<f64> = [0., 1., 2., 4., 9.]
            .iter()
            .flat_map(|x| [0.1 + x, 0.3, 0.0, 1.0])
            .collect();
        let (out, n) = moved(&cvs, [0.1, 0.3, 0.0], [0., 1., 8.], 4.0, Falloff::Smooth);
        assert_eq!(n, 3);
        let z: Vec<f64> = out.chunks(4).map(|h| h[2]).collect();
        for (z, want) in z.iter().zip([8.0, 6.75, 4.0, 0.0, 0.0]) {
            assert!((z - want).abs() < 1e-14, "{z} {want}");
        }
        assert!((out[5] - 1.14375).abs() < 1e-14);
        assert_eq!(out[12..], cvs[12..]);
        // Off to the side counts too.
        let (out, n) = moved(&cvs, [0.1, 3.3, 0.0], [0., 0., 1.], 4.0, Falloff::Linear);
        assert_eq!((n, out[2]), (3, 0.25));
    }

    /// The place of a control point is its own, not that times its weight, and so is the
    /// move. The weight stays.
    #[test]
    fn weights_do_not_bend_the_distance() {
        let cvs = [4.0, 0.0, 0.0, 2.0, 1.5, 0.0, 0.0, 0.5];
        let (out, n) = moved(&cvs, [2.0, 0.0, 0.0], [0., 0., 6.], 2.0, Falloff::Linear);
        assert_eq!(
            (n, &out[..]),
            (2, &[4., 0., 12., 2., 1.5, 0., 1.5, 0.5][..])
        );
    }

    #[test]
    fn no_radius_or_no_move_moves_nothing() {
        let cvs = [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0];
        for radius in [0.0, -1.0, f64::NAN] {
            let (out, n) = moved(&cvs, [0.0; 3], [0., 0., 5.], radius, Falloff::Smooth);
            assert_eq!((n, &out[..]), (0, &cvs[..]), "{radius}");
        }
        let (out, n) = moved(&cvs, [0.0; 3], [0.0; 3], 9.0, Falloff::Smooth);
        assert_eq!((n, &out[..]), (0, &cvs[..]));
    }

    #[test]
    fn the_reach_is_half_the_diagonal() {
        let cvs = [2.0, 0.0, 0.0, 2.0, 4.0, 4.0, 0.0, 1.0, 2.0, 1.0, 0.0, 1.0];
        assert_eq!(reach(&cvs), 2.5);
    }
}
