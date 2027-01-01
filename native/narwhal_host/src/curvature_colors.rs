// SPDX-License-Identifier: GPL-3.0-or-later
//! CurvatureAnalysis' display data: the curvature at every display vertex of the analysed
//! faces, from the exact surfaces, and its false colour. Nothing here changes geometry.

use crate::{document::Object, tess::Shaded};
use std::sync::Arc;

/// What the colours show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    #[default]
    Gaussian,
    Mean,
    MinRadius,
    MaxRadius,
}

impl Style {
    pub const ALL: [Style; 4] = [
        Style::Gaussian,
        Style::Mean,
        Style::MinRadius,
        Style::MaxRadius,
    ];

    /// The option word.
    pub fn word(self) -> &'static str {
        match self {
            Style::Gaussian => "Gaussian",
            Style::Mean => "Mean",
            Style::MinRadius => "MinRadius",
            Style::MaxRadius => "MaxRadius",
        }
    }

    /// What the message calls the value.
    pub fn label(self) -> &'static str {
        match self {
            Style::Gaussian => "Gaussian curvature",
            Style::Mean => "mean curvature",
            Style::MinRadius => "smallest radius",
            Style::MaxRadius => "largest radius",
        }
    }

    /// The value of two principal curvatures. The radius of a flat direction is infinite.
    pub fn value(self, [a, b]: [f64; 2]) -> f64 {
        match self {
            Style::Gaussian => a * b,
            Style::Mean => (a + b) / 2.0,
            Style::MinRadius => a.abs().max(b.abs()).recip(),
            Style::MaxRadius => a.abs().min(b.abs()).recip(),
        }
    }
}

/// One running analysis.
pub struct Curvature {
    pub style: Style,
    /// The colour range, red to blue; None: from the smallest to the largest value shown.
    pub range: Option<(f64, f64)>,
    /// The analysed objects and their exact BinTools shapes.
    pub objects: Vec<([u8; 16], Arc<[u8]>)>,
}

/// The smallest and largest of `values`, infinite ones left out (None: nothing is left).
pub fn span(values: &[Option<f64>]) -> Option<(f64, f64)> {
    values
        .iter()
        .flatten()
        .filter(|v| v.is_finite())
        .fold(None, |r, &v| {
            let (lo, hi) = r.unwrap_or((v, v));
            Some((lo.min(v), hi.max(v)))
        })
}

/// The false colour of `value` in `range`: DraftAngleAnalysis' ramp, red to blue. One value
/// all over (a range narrower than a millionth of its ends) is the middle, green; an
/// infinite radius is the blue end. OURS.
fn colour(value: f64, range: Option<(f64, f64)>) -> [f32; 4] {
    let (lo, hi) = range.unwrap_or((0.0, 1.0));
    if value == f64::INFINITY {
        crate::draft::colour(1.0, 0.0, 1.0)
    } else if hi - lo <= 1e-6 * lo.abs().max(hi.abs()) {
        crate::draft::colour(0.5, 0.0, 1.0)
    } else {
        crate::draft::colour(value, lo, hi)
    }
}

impl Curvature {
    /// The value per vertex of `shaded` (None: not analysed, or no curvature there).
    /// `objects` are the drawn objects `shaded`'s owners index.
    pub fn values(&self, objects: &[Object], shaded: &Shaded) -> Vec<Option<f64>> {
        let mut out = vec![None; shaded.positions.len()];
        for (id, bytes) in &self.objects {
            let Some(f) = crate::draft::face_points(objects, shaded, id) else {
                continue;
            };
            let Ok(pairs) = crate::exact::face_point_curvatures(bytes, &f.counts, &f.points) else {
                continue;
            };
            for (k, pair) in f.at.into_iter().zip(pairs) {
                let value = self.style.value(pair);
                out[k] = (!value.is_nan()).then_some(value);
            }
        }
        out
    }

    /// [`Curvature::values`] as colours.
    pub fn colors(&self, objects: &[Object], shaded: &Shaded) -> Vec<Option<[f32; 4]>> {
        let values = self.values(objects, shaded);
        let range = self.range.or_else(|| span(&values));
        values
            .into_iter()
            .map(|v| v.map(|v| colour(v, range)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A saddle bent 1/2 one way and 1/4 the other, and a cylinder of radius 4.
    #[test]
    fn the_four_styles_of_a_pair() {
        let saddle = [0.5, -0.25];
        let all = Style::ALL.map(|s| s.value(saddle));
        assert_eq!(all, [-0.125, 0.125, 2.0, 4.0]);
        let cylinder = Style::ALL.map(|s| s.value([0.25, 0.0]));
        assert_eq!(cylinder, [0.0, 0.125, 4.0, f64::INFINITY]);
    }

    #[test]
    fn the_range_runs_from_red_to_blue() {
        let (red, green, blue) = (
            [1.0, 0.0, 0.0, 1.0],
            [0.0, 1.0, 0.0, 1.0],
            [0.0, 0.0, 1.0, 1.0],
        );
        let r = Some((2.0, 4.0));
        assert_eq!([1.0, 3.0, 9.0].map(|v| colour(v, r)), [red, green, blue]);
        assert_eq!(colour(f64::INFINITY, r), blue);
        // One value all over, with the noise of the last digits.
        assert_eq!(colour(0.25, Some((0.25, 0.25 + 1e-12))), green);
        assert_eq!(colour(0.0, Some((0.0, 0.0))), green);
        // Flat in every direction: no finite radius at all.
        assert_eq!(colour(f64::INFINITY, None), blue);
    }

    #[test]
    fn the_span_leaves_out_infinite_and_missing_values() {
        let v = [Some(3.0), None, Some(f64::INFINITY), Some(-1.0)];
        assert_eq!(span(&v), Some((-1.0, 3.0)));
        assert_eq!(span(&[None, Some(f64::INFINITY)]), None);
    }
}
