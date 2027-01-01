// SPDX-License-Identifier: GPL-3.0-or-later
//! How far the neighbours of moved points follow (`SoftTransform`, #1874).
//!
//! A picked point moves the whole way. Another point of the same object follows by a share
//! that falls from 1 beside the nearest picked point to 0 at the radius, measured in a
//! straight line; at the radius and beyond it stays exactly where it is. Points at one place
//! have one distance, so they get one share and stay together.

pub type P3 = [f64; 3];

/// How the share falls over the radius.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shape {
    /// Flat at both ends: `1 - 3t^2 + 2t^3`.
    #[default]
    Smooth,
    /// A cone: `1 - t`.
    Linear,
    /// A dome, steep at the radius: `sqrt(1 - t^2)`.
    Sphere,
    /// A spike, flat at the radius: `(1 - t)^2`.
    Sharp,
}

impl Shape {
    pub const ALL: [Shape; 4] = [Shape::Smooth, Shape::Linear, Shape::Sphere, Shape::Sharp];

    pub fn name(self) -> &'static str {
        match self {
            Shape::Smooth => "Smooth",
            Shape::Linear => "Linear",
            Shape::Sphere => "Sphere",
            Shape::Sharp => "Sharp",
        }
    }

    /// The share at `t`, the distance as a fraction of the radius.
    pub fn share(self, t: f64) -> f64 {
        if t <= 0.0 {
            return 1.0;
        }
        // NaN too: such a point stays.
        if t.is_nan() || t >= 1.0 {
            return 0.0;
        }
        match self {
            Shape::Smooth => 1.0 - t * t * (3.0 - 2.0 * t),
            Shape::Linear => 1.0 - t,
            Shape::Sphere => (1.0 - t * t).sqrt(),
            Shape::Sharp => (1.0 - t) * (1.0 - t),
        }
    }
}

/// The share of each of `points` when those numbered `picked` move.
pub fn shares(points: &[P3], picked: &[usize], radius: f64, shape: Shape) -> Vec<f64> {
    let mut out = vec![0.0; points.len()];
    let mut at: Vec<P3> = picked
        .iter()
        .filter_map(|&k| points.get(k).copied())
        .collect();
    if at.is_empty() {
        return out;
    }
    // Sorted along the axis the picked points spread most on, so that only those within the
    // best distance so far are measured.
    let spread = |i: usize| {
        let (lo, hi) = at
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| {
                (lo.min(p[i]), hi.max(p[i]))
            });
        hi - lo
    };
    let widths = [spread(0), spread(1), spread(2)];
    let axis = (1..3).fold(0, |a, i| if widths[i] > widths[a] { i } else { a });
    at.sort_by(|a, b| a[axis].total_cmp(&b[axis]));
    at.dedup();
    for (p, s) in points.iter().zip(&mut out) {
        let mut best = radius * radius;
        let from = at.partition_point(|q| q[axis] < p[axis]);
        let mut near = |q: &P3| {
            let d = [q[0] - p[0], q[1] - p[1], q[2] - p[2]];
            if d[axis] * d[axis] >= best {
                return false;
            }
            best = best.min(d[0] * d[0] + d[1] * d[1] + d[2] * d[2]);
            true
        };
        for q in &at[from..] {
            if !near(q) {
                break;
            }
        }
        for q in at[..from].iter().rev() {
            if !near(q) {
                break;
            }
        }
        *s = shape.share(best.sqrt() / radius);
    }
    for &k in picked {
        if let Some(s) = out.get_mut(k) {
            *s = 1.0;
        }
    }
    out
}

/// `from` taken the part `share` of the way to `to`; the whole way is `to` exactly.
pub fn follow(from: P3, to: P3, share: f64) -> P3 {
    if share >= 1.0 {
        return to;
    }
    [0, 1, 2].map(|i| from[i] + share * (to[i] - from[i]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(n: usize) -> Vec<P3> {
        (0..n).map(|i| [i as f64, 0.0, 0.0]).collect()
    }

    #[test]
    fn every_shape_falls_from_one_to_zero() {
        for s in Shape::ALL {
            assert_eq!((s.share(0.0), s.share(1.0), s.share(7.0)), (1.0, 0.0, 0.0));
            assert_eq!(s.share(f64::NAN), 0.0);
            let v: Vec<f64> = (0..=20).map(|i| s.share(i as f64 / 20.0)).collect();
            assert!(v.windows(2).all(|w| w[0] > w[1]), "{s:?}: {v:?}");
        }
        assert_eq!(Shape::Smooth.share(0.25), 0.84375);
        assert_eq!(Shape::Linear.share(0.25), 0.75);
        assert_eq!(Shape::Sphere.share(0.6), 0.8);
        assert_eq!(Shape::Sharp.share(0.25), 0.5625);
    }

    #[test]
    fn neighbours_inside_the_radius_follow_and_the_rest_stay() {
        let s = shares(&line(12), &[2], 5.0, Shape::Linear);
        let want = [0.6, 0.8, 1.0, 0.8, 0.6, 0.4, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0];
        for (a, b) in s.iter().zip(want) {
            assert!((a - b).abs() < 1e-12, "{s:?}");
        }
        // At the radius exactly nothing moves at all.
        assert_eq!(s[7], 0.0);
    }

    /// The nearest picked point counts, whichever way the points lie: the same as measuring
    /// every pair.
    #[test]
    fn the_nearest_picked_point_decides() {
        let mut seed = 7u64;
        let mut next = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 40) as f64 / (1u64 << 24) as f64
        };
        for axis in 0..3 {
            let mut points: Vec<P3> = Vec::new();
            for _ in 0..400 {
                let mut p = [next(), next(), next()];
                p[axis] *= 10.0;
                points.push(p);
            }
            let picked: Vec<usize> = (0..400).step_by(37).collect();
            let got = shares(&points, &picked, 0.5, Shape::Linear);
            for (p, g) in points.iter().zip(&got) {
                let d = picked
                    .iter()
                    .map(|&k| {
                        let q = points[k];
                        let d = [0, 1, 2].map(|i| q[i] - p[i]);
                        (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
                    })
                    .fold(f64::INFINITY, f64::min);
                assert!((g - Shape::Linear.share(d / 0.5)).abs() < 1e-12);
            }
            assert!(got.contains(&0.0), "some are out of reach");
        }
    }

    #[test]
    fn points_at_one_place_get_one_share_and_bad_numbers_are_ignored() {
        let mut p = line(4);
        p.extend(line(4));
        let s = shares(&p, &[1, 99], 2.0, Shape::Smooth);
        assert_eq!(s[..4], s[4..]);
        assert_eq!((s[1], s[5]), (1.0, 1.0));
        assert_eq!(shares(&p, &[], 2.0, Shape::Smooth), vec![0.0; 8]);
        assert_eq!(shares(&p, &[99], 2.0, Shape::Smooth), vec![0.0; 8]);
    }

    #[test]
    fn a_whole_share_lands_exactly() {
        let (a, b) = ([1e9, 0.2, 0.3], [0.1, -7.3, 0.1 + 0.2]);
        assert_eq!(follow(a, b, 1.0), b);
        assert_eq!(follow([0.0; 3], [2.0, 4.0, -8.0], 0.25), [0.5, 1.0, -2.0]);
        assert_eq!(follow(a, b, 0.0), a);
    }
}
