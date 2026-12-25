//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure bounding-box alignment for the `Align` command: given each object's
//! bounds in the alignment frame (the active CPlane, or World), the in-plane
//! offset that brings its chosen edge or centre onto a common target.
//!
//! The bounds are `[xmin, ymin, zmin, xmax, ymax, zmax]` measured in the frame;
//! the result is a frame-local `[dx, dy]` per object. Nothing moves along the
//! frame's z axis. The target is the picked location, or the matching edge or
//! centre of the overall box of every object.

/// The alignment options of the command, by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignMode {
    Bottom,
    Top,
    Left,
    Right,
    /// Horizontal centres lined up (the frame x of each centre).
    HorizCenter,
    /// Vertical centres lined up (the frame y of each centre).
    VertCenter,
    /// Both centres lined up.
    Concentric,
}

impl AlignMode {
    pub const ALL: [(&'static str, AlignMode); 7] = [
        ("Bottom", AlignMode::Bottom),
        ("Concentric", AlignMode::Concentric),
        ("HorizCenter", AlignMode::HorizCenter),
        ("Left", AlignMode::Left),
        ("Right", AlignMode::Right),
        ("Top", AlignMode::Top),
        ("VertCenter", AlignMode::VertCenter),
    ];

    pub fn name(self) -> &'static str {
        Self::ALL.iter().find(|(_, m)| *m == self).expect("named").0
    }

    /// The frame-local value of box `b` this mode aligns along x, and along y.
    fn keys(self, b: &[f64; 6]) -> (Option<f64>, Option<f64>) {
        let cx = 0.5 * (b[0] + b[3]);
        let cy = 0.5 * (b[1] + b[4]);
        match self {
            AlignMode::Bottom => (None, Some(b[1])),
            AlignMode::Top => (None, Some(b[4])),
            AlignMode::Left => (Some(b[0]), None),
            AlignMode::Right => (Some(b[3]), None),
            AlignMode::HorizCenter => (Some(cx), None),
            AlignMode::VertCenter => (None, Some(cy)),
            AlignMode::Concentric => (Some(cx), Some(cy)),
        }
    }
}

/// Frame-local `[dx, dy]` per box. `target`: the picked location in the frame
/// (only the coordinates the mode aligns are used); `None` aligns to the overall
/// box of all inputs. `None` when there is no box or a coordinate is not finite.
pub fn align_offsets(
    bounds: &[[f64; 6]],
    mode: AlignMode,
    target: Option<[f64; 2]>,
) -> Option<Vec<[f64; 2]>> {
    if bounds.is_empty()
        || bounds
            .iter()
            .any(|b| b.iter().any(|v| !v.is_finite()) || b[0] > b[3] || b[1] > b[4])
        || target.is_some_and(|t| t.iter().any(|v| !v.is_finite()))
    {
        return None;
    }
    let goal = match target {
        Some(t) => t,
        None => {
            let mut all = bounds[0];
            for b in &bounds[1..] {
                for k in 0..3 {
                    all[k] = all[k].min(b[k]);
                    all[k + 3] = all[k + 3].max(b[k + 3]);
                }
            }
            let (x, y) = mode.keys(&all);
            [x.unwrap_or(0.0), y.unwrap_or(0.0)]
        }
    };
    Some(
        bounds
            .iter()
            .map(|b| {
                let (x, y) = mode.keys(b);
                [
                    x.map_or(0.0, |x| goal[0] - x),
                    y.map_or(0.0, |y| goal[1] - y),
                ]
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: [f64; 6] = [0.0, 0.0, 0.0, 2.0, 1.0, 1.0];
    const B: [f64; 6] = [5.0, 3.0, -1.0, 6.0, 7.0, 4.0];

    #[test]
    fn each_mode_aligns_to_the_overall_box() {
        let off = |m| align_offsets(&[A, B], m, None).unwrap();
        assert_eq!(off(AlignMode::Bottom), vec![[0.0, 0.0], [0.0, -3.0]]);
        assert_eq!(off(AlignMode::Top), vec![[0.0, 6.0], [0.0, 0.0]]);
        assert_eq!(off(AlignMode::Left), vec![[0.0, 0.0], [-5.0, 0.0]]);
        assert_eq!(off(AlignMode::Right), vec![[4.0, 0.0], [0.0, 0.0]]);
        // Overall box x 0..6 (centre 3), y 0..7 (centre 3.5).
        assert_eq!(off(AlignMode::HorizCenter), vec![[2.0, 0.0], [-2.5, 0.0]]);
        assert_eq!(off(AlignMode::VertCenter), vec![[0.0, 3.0], [0.0, -1.5]]);
        assert_eq!(off(AlignMode::Concentric), vec![[2.0, 3.0], [-2.5, -1.5]]);
    }

    #[test]
    fn a_picked_location_is_the_target() {
        let got = align_offsets(&[A, B], AlignMode::Bottom, Some([100.0, 10.0])).unwrap();
        assert_eq!(got, vec![[0.0, 10.0], [0.0, 7.0]]);
        let got = align_offsets(&[A, B], AlignMode::Concentric, Some([1.0, 1.0])).unwrap();
        assert_eq!(got, vec![[0.0, 0.5], [-4.5, -4.0]]);
    }

    #[test]
    fn bad_input_is_refused() {
        assert!(align_offsets(&[], AlignMode::Top, None).is_none());
        let mut nan = A;
        nan[2] = f64::NAN;
        assert!(align_offsets(&[nan], AlignMode::Top, None).is_none());
        let inverted = [3.0, 0.0, 0.0, 2.0, 1.0, 1.0];
        assert!(align_offsets(&[inverted], AlignMode::Top, None).is_none());
        assert!(align_offsets(&[A], AlignMode::Top, Some([0.0, f64::INFINITY])).is_none());
    }

    #[test]
    fn names_round_trip() {
        for (n, m) in AlignMode::ALL {
            assert_eq!(m.name(), n);
        }
    }
}
