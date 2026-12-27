//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Chosen coordinates of points set to those of one location (`SetPt`, #1431).
//!
//! In World the coordinate is replaced, so it is the location's to the last bit and the
//! others are untouched. In a frame with unit axes the point moves along each chosen axis
//! by the difference of the two coordinates. A control point keeps its weight.

type P3 = [f64; 3];

/// Which coordinates are set, where to, and the axes they are measured along (`None` for
/// World).
#[derive(Clone, Copy, Debug)]
pub struct Place {
    pub set: [bool; 3],
    pub to: P3,
    pub axes: Option<[P3; 3]>,
}

impl Place {
    pub fn point(&self, p: P3) -> P3 {
        if self.set == [true; 3] {
            return self.to;
        }
        let Some(axes) = self.axes else {
            return std::array::from_fn(|c| if self.set[c] { self.to[c] } else { p[c] });
        };
        let mut out = p;
        for (axis, _) in axes.iter().zip(self.set).filter(|(_, on)| *on) {
            let by: f64 = (0..3).map(|c| (self.to[c] - p[c]) * axis[c]).sum();
            (0..3).for_each(|c| out[c] += by * axis[c]);
        }
        out
    }

    /// Homogeneous control points `(w*x, w*y, w*z, w)` with those numbered in `picked`
    /// placed, or all of them.
    pub fn control_points(&self, cvs: &[f64], picked: Option<&[usize]>) -> Vec<f64> {
        let mut out = cvs.to_vec();
        for (k, h) in out.chunks_exact_mut(4).enumerate() {
            if picked.is_some_and(|on| !on.contains(&k)) {
                continue;
            }
            let p = [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
            let q = self.point(p);
            for c in 0..3 {
                if q[c] != p[c] {
                    h[c] = q[c] * h[3];
                }
            }
        }
        out
    }
}

/// How far control points spread: 0 when they lie on one point within `tolerance`, 1 on a
/// line, 2 otherwise.
pub fn spread(cvs: &[f64], tolerance: f64) -> usize {
    let points: Vec<P3> = cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect();
    let Some(first) = points.first() else {
        return 0;
    };
    let from = |p: &P3| -> P3 { std::array::from_fn(|c| p[c] - first[c]) };
    let length = |v: P3| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let far = points
        .iter()
        .map(from)
        .max_by(|a, b| length(*a).total_cmp(&length(*b)))
        .unwrap_or_default();
    let size = length(far);
    if size <= tolerance {
        return 0;
    }
    let off = points.iter().map(from).any(|v| {
        let cross = [
            v[1] * far[2] - v[2] * far[1],
            v[2] * far[0] - v[0] * far[2],
            v[0] * far[1] - v[1] * far[0],
        ];
        length(cross) / size > tolerance
    });
    1 + usize::from(off)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_coordinates_are_replaced_exactly() {
        let place = Place {
            set: [false, true, false],
            to: [9.0, 0.1, 9.0],
            axes: None,
        };
        assert_eq!(place.point([0.3, 7.0, 1e9]), [0.3, 0.1, 1e9]);
        // The weight stays, and a control point that is not picked stays altogether.
        let cvs = [0.3, 7.0, 0.7, 1.0, 0.9, 6.0, 0.3, 3.0, 5.0, 5.0, 5.0, 1.0];
        let out = place.control_points(&cvs, Some(&[0, 1]));
        assert_eq!(out[..4], [0.3, 0.1, 0.7, 1.0]);
        assert_eq!(out[4..8], [0.9, 0.1 * 3.0, 0.3, 3.0]);
        assert_eq!(out[8..], cvs[8..]);
        assert_eq!(place.control_points(&cvs, None)[8..], [5.0, 0.1, 5.0, 1.0]);
        let all = Place {
            set: [true; 3],
            ..place
        };
        assert_eq!(all.point([1.0, 2.0, 3.0]), [9.0, 0.1, 9.0]);
    }

    /// Axes turned by the 3-4-5 triangle: the chosen coordinates become the location's and
    /// the others stay.
    #[test]
    fn coordinates_of_a_turned_frame() {
        let axes = [[0.6, 0.8, 0.0], [-0.8, 0.6, 0.0], [0.0, 0.0, 1.0]];
        let along = |p: P3| axes.map(|a| (0..3).map(|c| a[c] * p[c]).sum::<f64>());
        let to = [4.0, -1.0, 2.0];
        for set in [
            [true, false, false],
            [false, true, false],
            [false, true, true],
            [true, false, true],
            [true; 3],
        ] {
            let place = Place {
                set,
                to,
                axes: Some(axes),
            };
            for p in [[0.0, 0.0, 0.0], [10.0, 3.0, -4.0], [-7.0, 8.0, 5.0]] {
                let (q, was, goal) = (along(place.point(p)), along(p), along(to));
                for c in 0..3 {
                    let want = if set[c] { goal[c] } else { was[c] };
                    assert!((q[c] - want).abs() < 1e-14, "{set:?} {p:?}");
                }
            }
        }
    }

    #[test]
    fn points_and_lines_are_told_from_planes() {
        let on = |p: &[P3]| -> Vec<f64> {
            p.iter()
                .flat_map(|p| [2.0 * p[0], 2.0 * p[1], 2.0 * p[2], 2.0])
                .collect()
        };
        let line = [[1., 1., 1.], [2., 3., 4.], [0., -1., -2.], [1., 1., 1.]];
        assert_eq!(spread(&on(&line), 0.01), 1);
        assert_eq!(spread(&on(&[line[0]; 5]), 0.01), 0);
        assert_eq!(spread(&on(&[line[0], [1., 1., 1.009]]), 0.01), 0);
        assert_eq!(spread(&on(&[line[0], [1., 1., 1.02]]), 0.01), 1);
        assert_eq!(spread(&on(&[line[0], line[1], [2., 3., 3.9]]), 0.01), 2);
        assert_eq!(spread(&on(&[line[0], line[1], [2., 3., 3.99]]), 0.01), 1);
        assert_eq!(spread(&[], 0.01), 0);
    }
}
