//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Which vertices of a polyline to keep (`ReducePolyline`, #1210).
//!
//! The path between two kept vertices starts as one straight segment. While a vertex in
//! between lies farther than the tolerance from that segment, the farthest one is kept
//! and splits it (Douglas-Peucker). So every vertex that goes lies within the tolerance
//! of the segment that replaces it, and every vertex that stays is an original one.

type P3 = [f64; 3];

/// What [`reduce_polyline`] decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reduction {
    /// The vertices to keep, in order: at least one goes.
    Keep(Vec<usize>),
    /// No vertex is within the tolerance.
    Unchanged,
    /// A closed polyline of which fewer than three corners would be left.
    Collapses,
}

fn distance_to_segment(p: P3, a: P3, b: P3) -> f64 {
    let ab = [0, 1, 2].map(|i| b[i] - a[i]);
    let ap = [0, 1, 2].map(|i| p[i] - a[i]);
    let dot = |u: P3, v: P3| u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
    let square = dot(ab, ab);
    let t = if square > 0.0 {
        (dot(ap, ab) / square).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let off = [0, 1, 2].map(|i| ap[i] - t * ab[i]);
    dot(off, off).sqrt()
}

/// Decides which `points` stay. The first and last always do. A closed polyline, whose
/// first and last points are equal, stays closed. A tolerance of 0 removes nothing, not
/// even a vertex on a straight line. `None` for fewer than two points, a coordinate that
/// is not finite, or a tolerance that is negative or not finite.
pub fn reduce_polyline(points: &[P3], tolerance: f64) -> Option<Reduction> {
    let usable = points.iter().flatten().all(|v| v.is_finite());
    if points.len() < 2 || !usable || !tolerance.is_finite() || tolerance < 0.0 {
        return None;
    }
    if tolerance == 0.0 {
        return Some(Reduction::Unchanged);
    }
    let last = points.len() - 1;
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[last] = true;
    let mut open = vec![(0, last)];
    while let Some((a, b)) = open.pop() {
        let farthest = (a + 1..b)
            .map(|i| (i, distance_to_segment(points[i], points[a], points[b])))
            .max_by(|x, y| x.1.total_cmp(&y.1));
        if let Some((i, _)) = farthest.filter(|(_, d)| *d > tolerance) {
            keep[i] = true;
            open.extend([(a, i), (i, b)]);
        }
    }
    let kept: Vec<usize> = (0..points.len()).filter(|&i| keep[i]).collect();
    Some(if kept.len() == points.len() {
        Reduction::Unchanged
    } else if points[0] == points[last] && kept.len() < 4 {
        Reduction::Collapses
    } else {
        Reduction::Keep(kept)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use narwhal_detmath::DetMath;

    fn kept(points: &[P3], tolerance: f64) -> Vec<usize> {
        match reduce_polyline(points, tolerance) {
            Some(Reduction::Keep(kept)) => kept,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn collinear_points_collapse_to_the_two_ends() {
        // On the line through (1, 2, 3) along (2, -1, 0.5), unevenly spaced.
        let line: Vec<P3> = [0.0, 0.5, 0.75, 4.0, 7.0]
            .map(|t| [1.0 + 2.0 * t, 2.0 - t, 3.0 + 0.5 * t])
            .into();
        assert_eq!(kept(&line, 1e-9), [0, 4]);
        // A vertex beyond the end is on the line but not on the segment: it stays.
        let back = [[0., 0., 0.], [4., 0., 0.], [9., 0., 0.], [6., 0., 0.]];
        assert_eq!(kept(&back, 1.0), [0, 2, 3]);
    }

    #[test]
    fn a_vertex_goes_only_within_the_tolerance() {
        let bump = [[0., 0., 0.], [2., 0.5, 0.], [4., 0., 0.]];
        assert_eq!(kept(&bump, 0.5), [0, 2]);
        assert_eq!(reduce_polyline(&bump, 0.49), Some(Reduction::Unchanged));
        // The same height out of the plane counts the same.
        let lifted = [[0., 0., 0.], [2., 0., 0.5], [4., 0., 0.]];
        assert_eq!(kept(&lifted, 0.5), [0, 2]);
        assert_eq!(reduce_polyline(&lifted, 0.49), Some(Reduction::Unchanged));
    }

    #[test]
    fn no_removed_vertex_is_farther_than_the_tolerance() {
        // A coil whose radius and rise both change, so no two spans are alike.
        let coil: Vec<P3> = (0..400)
            .map(|i| {
                let a = f64::from(i) * 0.05;
                [(3.0 + 0.1 * a) * a.dcos(), 3.0 * a.dsin(), 0.02 * a * a]
            })
            .collect();
        let mut counts = Vec::new();
        for tolerance in [0.01, 0.1, 1.0] {
            let kept = kept(&coil, tolerance);
            assert_eq!((kept[0], kept[kept.len() - 1]), (0, 399));
            for pair in kept.windows(2) {
                for p in &coil[pair[0]..=pair[1]] {
                    let d = distance_to_segment(*p, coil[pair[0]], coil[pair[1]]);
                    assert!(d <= tolerance, "{d} > {tolerance}");
                }
            }
            counts.push(kept.len());
        }
        assert!(counts.windows(2).all(|c| c[1] < c[0]), "{counts:?}");
    }

    #[test]
    fn zero_removes_nothing() {
        let line = [[0., 0., 0.], [1., 0., 0.], [2., 0., 0.]];
        assert_eq!(reduce_polyline(&line, 0.0), Some(Reduction::Unchanged));
    }

    #[test]
    fn a_closed_polyline_stays_closed_or_is_left_alone() {
        // A 4 x 4 square from its corner, with a vertex on the middle of each side.
        let square = [
            [0., 0., 0.],
            [2., 0., 0.],
            [4., 0., 0.],
            [4., 2., 0.],
            [4., 4., 0.],
            [2., 4., 0.],
            [0., 4., 0.],
            [0., 2., 0.],
            [0., 0., 0.],
        ];
        assert_eq!(kept(&square, 0.1), [0, 2, 4, 6, 8]);
        // Only the far corner would be left, or not even that.
        for tolerance in [3.0, 100.0] {
            let collapses = Some(Reduction::Collapses);
            assert_eq!(reduce_polyline(&square, tolerance), collapses);
        }
    }

    #[test]
    fn unusable_input_is_refused() {
        let line = [[0., 0., 0.], [1., 0., 0.], [2., 0., 0.]];
        for tolerance in [-1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(reduce_polyline(&line, tolerance), None);
        }
        assert_eq!(reduce_polyline(&line[..1], 1.0), None);
        let broken = [[0., 0., 0.], [f64::NAN, 0., 0.], [2., 0., 0.]];
        assert_eq!(reduce_polyline(&broken, 1.0), None);
    }
}
