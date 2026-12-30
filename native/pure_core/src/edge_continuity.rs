//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! What samples of two faces along an edge say about how they meet (`EdgeContinuity`,
//! #1560): the largest distance, angle and difference in curvature, and the class reached.
//!
//! * G0: the faces are nowhere farther apart than the tolerance.
//! * G1: also, they are nowhere at a larger angle than the angle tolerance.
//! * G2: also, their normal curvatures across the edge agree everywhere.
//!
//! OURS: curvatures agree when they differ by no more than one percent of the larger one
//! (or by 1e-9, as two flat faces do); a sample at which a face has no tangent plane counts
//! for the distance only, and an edge with no other samples reaches G0 at most.

type P3 = [f64; 3];

/// Values for each sample as the exact kernel gives them.
pub const VALUES: usize = 11;
/// The largest difference between curvatures that agree, as a part of the larger one.
pub const CURVATURE_TOLERANCE: f64 = 0.01;
const FLAT: f64 = 1e-9;

/// Two faces at one place along the edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    /// The points on the first and on the other face.
    pub points: [P3; 2],
    pub distance: f64,
    /// The angle in degrees by which they are not tangent, and their normal curvatures
    /// across the edge; `None` where one has no tangent plane.
    pub bend: Option<(f64, [f64; 2])>,
}

impl Sample {
    fn difference(&self) -> f64 {
        self.bend.map_or(0.0, |(_, [a, b])| (a - b).abs())
    }

    fn agrees(&self) -> bool {
        self.bend.is_some_and(|(_, [a, b])| {
            self.difference() <= (CURVATURE_TOLERANCE * a.abs().max(b.abs())).max(FLAT)
        })
    }
}

/// The kernel's values as samples; `None` when they are not whole samples.
pub fn samples(values: &[f64]) -> Option<Vec<Sample>> {
    if values.is_empty()
        || !values.len().is_multiple_of(VALUES)
        || values.iter().any(|v| !v.is_finite())
    {
        return None;
    }
    let one = |v: &[f64]| Sample {
        points: [[v[0], v[1], v[2]], [v[3], v[4], v[5]]],
        distance: v[6],
        bend: (v[10] != 0.0).then(|| (v[7].to_degrees(), [v[8], v[9]])),
    };
    Some(values.chunks_exact(VALUES).map(one).collect())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Report {
    pub distance: f64,
    /// Degrees.
    pub angle: f64,
    pub curvature: f64,
    /// 0, 1 or 2; `None`: the faces do not meet.
    pub class: Option<u8>,
    /// The sample that is worst in what keeps the class from being higher (for G2: in
    /// curvature).
    pub worst: usize,
}

/// The first sample with the largest `of`.
fn largest(samples: &[Sample], of: impl Fn(&Sample) -> f64) -> (f64, usize) {
    let mut best = (f64::NEG_INFINITY, 0);
    for (k, s) in samples.iter().enumerate() {
        if of(s) > best.0 {
            best = (of(s), k);
        }
    }
    best
}

/// `samples` must not be empty.
pub fn report(samples: &[Sample], tolerance: f64, angle_tolerance: f64) -> Report {
    let distance = largest(samples, |s| s.distance);
    // Places without a tangent plane come last.
    let angle = largest(samples, |s| s.bend.map_or(-1.0, |b| b.0));
    let curvature = largest(samples, |s| s.bend.map_or(-1.0, |_| s.difference()));
    let bends = || samples.iter().filter(|s| s.bend.is_some());
    let (class, worst) = if distance.0 > tolerance {
        (None, distance.1)
    } else if angle.0 > angle_tolerance || bends().next().is_none() {
        (Some(0), angle.1)
    } else if !bends().all(Sample::agrees) {
        // The largest difference may be one that agrees, between two strong curvatures.
        let off = |s: &Sample| if s.agrees() { -1.0 } else { s.difference() };
        (Some(1), largest(samples, off).1)
    } else {
        (Some(2), curvature.1)
    };
    Report {
        distance: distance.0,
        angle: angle.0.max(0.0),
        curvature: curvature.0.max(0.0),
        class,
        worst,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(distance: f64, bend: Option<(f64, [f64; 2])>) -> Sample {
        Sample {
            points: [[0.0; 3], [distance, 0.0, 0.0]],
            distance,
            bend,
        }
    }

    fn class(all: &[Sample]) -> (Option<u8>, usize) {
        let r = report(all, 0.001, 1.0);
        (r.class, r.worst)
    }

    #[test]
    fn each_class_needs_the_one_below_and_names_its_worst_place() {
        let good = sample(0.0, Some((0.0, [0.5, 0.5])));
        assert_eq!(class(&[good, good]), (Some(2), 0));
        let bent = sample(0.001, Some((1.0, [0.5, 0.0])));
        assert_eq!(class(&[good, bent, good]), (Some(1), 1));
        let sharp = sample(0.0, Some((1.001, [0.5, 0.5])));
        assert_eq!(class(&[bent, good, sharp]), (Some(0), 2));
        let apart = sample(0.0011, Some((0.0, [0.5, 0.5])));
        assert_eq!(class(&[bent, sharp, apart]), (None, 2));
        let r = report(&[bent, sharp, apart], 0.001, 1.0);
        assert_eq!((r.distance, r.angle, r.curvature), (0.0011, 1.001, 0.5));
    }

    #[test]
    fn curvatures_agree_within_a_part_of_the_larger() {
        let of = |a, b| sample(0.0, Some((0.0, [a, b])));
        assert_eq!(class(&[of(100.0, 99.1)]), (Some(2), 0));
        assert_eq!(class(&[of(100.0, 98.9)]), (Some(1), 0));
        assert_eq!(class(&[of(0.0, 5e-10)]), (Some(2), 0));
        assert_eq!(class(&[of(0.0, 1e-3)]), (Some(1), 0));
        assert_eq!(class(&[of(0.5, -0.5)]), (Some(1), 0), "an S");
        // The largest difference agrees, the smaller one does not: that is the worst place.
        let all = [of(100.0, 99.1), of(0.5, 0.0)];
        assert_eq!(class(&all), (Some(1), 1));
        assert!((report(&all, 0.001, 1.0).curvature - 0.9).abs() < 1e-12);
    }

    #[test]
    fn a_place_without_a_tangent_plane_counts_for_the_distance_only() {
        let none = sample(0.0, None);
        let good = sample(0.0, Some((0.0, [0.5, 0.5])));
        assert_eq!(class(&[none, good]), (Some(2), 1));
        assert_eq!(class(&[none, none]), (Some(0), 0));
        assert_eq!(class(&[good, sample(1.0, None)]), (None, 1));
    }

    #[test]
    fn the_kernels_values_are_read_in_order() {
        let half = std::f64::consts::FRAC_PI_2;
        let v = [1., 2., 3., 4., 5., 6., 7., half, 8., 9., 1.];
        let s = samples(&[&v[..], &v[..10], &[0.0]].concat()).unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].points, [[1., 2., 3.], [4., 5., 6.]]);
        assert_eq!(s[0].distance, 7.0);
        assert_eq!(s[0].bend, Some((90.0, [8.0, 9.0])));
        assert_eq!(s[1].bend, None);
        assert_eq!(samples(&v[1..]), None);
        assert_eq!(samples(&[]), None);
        assert_eq!(samples(&[f64::NAN; VALUES]), None);
    }
}
