// SPDX-License-Identifier: GPL-3.0-or-later
//! DraftAngleAnalysis' display data: the draft angle at every display vertex of the
//! analysed faces, from the exact surface normals, and its false colour. Nothing here
//! changes geometry.

use crate::{document::Object, tess::Shaded, tess::P3};
use std::sync::Arc;

/// One running analysis.
pub struct Draft {
    /// Unit pull direction.
    pub direction: P3,
    /// Degrees: the colour ramp runs from `min` (red) to `max` (blue). OURS.
    pub min: f64,
    pub max: f64,
    /// The analysed objects and their exact BinTools shapes.
    pub objects: Vec<([u8; 16], Arc<[u8]>)>,
}

/// The draft angle in degrees of a surface with outward unit normal `normal`: 0 where the
/// surface runs along the pull, +90 where it faces it, -90 where it faces away.
pub fn draft_angle(normal: P3, direction: P3) -> f64 {
    let d: f64 = (0..3).map(|k| normal[k] * direction[k]).sum();
    d.clamp(-1.0, 1.0).asin().to_degrees()
}

/// The false colour of `angle`: a hue ramp from red at `min` to blue at `max`, angles
/// outside clamped to the ends. OURS.
pub fn colour(angle: f64, min: f64, max: f64) -> [f32; 4] {
    let t = ((angle - min) / (max - min)).clamp(0.0, 1.0) as f32;
    let h = t * 4.0; // red 0, yellow 1, green 2, cyan 3, blue 4 (sixths of the hue circle)
    let ramp = |x: f32| x.clamp(0.0, 1.0);
    [ramp(2.0 - h), ramp(h.min(4.0 - h)), ramp(h - 2.0), 1.0]
}

impl Draft {
    /// The draft angle per vertex of `shaded` (None: not analysed, or no normal there).
    /// `objects` are the drawn objects `shaded`'s owners index.
    pub fn angles(&self, objects: &[Object], shaded: &Shaded) -> Vec<Option<f64>> {
        let mut out = vec![None; shaded.positions.len()];
        for (id, bytes) in &self.objects {
            let Some(owner) = objects.iter().position(|o| &o.id == id) else {
                continue;
            };
            let mut spans: Vec<_> = shaded
                .face_spans
                .iter()
                .filter(|s| s.owner as usize == owner)
                .collect();
            spans.sort_by_key(|s| s.face);
            let (mut counts, mut points, mut at) = (Vec::new(), Vec::new(), Vec::new());
            // Counts for faces 0 ..= the last drawn one.
            counts.resize(spans.last().map_or(0, |s| s.face as usize + 1), 0u64);
            for s in spans {
                let range = s.start as usize..(s.start + s.len) as usize;
                let (Some(count), Some(p)) = (
                    counts.get_mut(s.face as usize),
                    shaded.positions.get(range.clone()),
                ) else {
                    continue;
                };
                *count = u64::from(s.len);
                points.extend_from_slice(p);
                at.extend(range);
            }
            if points.is_empty() {
                continue;
            }
            let Ok(normals) = crate::exact::face_point_normals(bytes, &counts, &points) else {
                continue;
            };
            for (k, n) in at.into_iter().zip(normals) {
                out[k] = (n != [0.0; 3]).then(|| draft_angle(n, self.direction));
            }
        }
        out
    }

    /// [`Draft::angles`] as colours.
    pub fn colors(&self, objects: &[Object], shaded: &Shaded) -> Vec<Option<[f32; 4]>> {
        self.angles(objects, shaded)
            .into_iter()
            .map(|a| a.map(|a| colour(a, self.min, self.max)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angle_and_colour_ramp() {
        let z = [0.0, 0.0, 1.0];
        assert!(draft_angle([1.0, 0.0, 0.0], z).abs() < 1e-12);
        assert!((draft_angle(z, z) - 90.0).abs() < 1e-9);
        assert!((draft_angle([0.0, 0.0, -1.0], z) + 90.0).abs() < 1e-9);
        assert_eq!(colour(-9.0, -5.0, 5.0), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(colour(0.0, -5.0, 5.0), [0.0, 1.0, 0.0, 1.0]);
        assert_eq!(colour(9.0, -5.0, 5.0), [0.0, 0.0, 1.0, 1.0]);
    }
}
