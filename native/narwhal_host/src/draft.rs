// SPDX-License-Identifier: GPL-3.0-or-later
//! DraftAngleAnalysis' display data: the draft angle at every display vertex of the
//! analysed faces, from the exact surface normals, and its false colour. Nothing here
//! changes geometry. ThicknessAnalysis (#1864) shares it: the same exact normals, each
//! vertex coloured by the exact wall thickness along its inward normal.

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
    /// ThicknessAnalysis: colour by the wall thickness (`min` / `max` are distances).
    pub thickness: bool,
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

/// ThicknessAnalysis' colour of a wall `t` thick (MEASURED, reference help: red at or
/// below the minimum distance, white beyond the maximum, between them from red towards
/// blue). The in-between ramp is the draft angle's hue ramp (OURS).
pub fn thickness_colour(t: f64, min: f64, max: f64) -> [f32; 4] {
    if t <= min {
        [1.0, 0.0, 0.0, 1.0]
    } else if t > max {
        [1.0, 1.0, 1.0, 1.0]
    } else {
        colour(t, min, max)
    }
}

impl Draft {
    /// The draft angle per vertex of `shaded` (None: not analysed, or no normal there).
    /// `objects` are the drawn objects `shaded`'s owners index.
    pub fn angles(&self, objects: &[Object], shaded: &Shaded) -> Vec<Option<f64>> {
        self.normals(objects, shaded)
            .into_iter()
            .map(|n| n.map(|n| draft_angle(n, self.direction)))
            .collect()
    }

    /// The exact wall thickness per vertex of `shaded`: along the inward normal to the
    /// solid's other side (None: not analysed, no normal, or the ray meets nothing).
    pub fn thicknesses(&self, objects: &[Object], shaded: &Shaded) -> Vec<Option<f64>> {
        let normals = self.normals(objects, shaded);
        let mut out = vec![None; normals.len()];
        for (id, bytes) in &self.objects {
            let Some(owner) = objects.iter().position(|o| &o.id == id) else {
                continue;
            };
            let (mut at, mut rays) = (Vec::new(), Vec::new());
            for s in shaded
                .face_spans
                .iter()
                .filter(|s| s.owner as usize == owner)
            {
                for k in s.start as usize..(s.start + s.len) as usize {
                    if let (Some(Some(n)), Some(&p)) = (normals.get(k), shaded.positions.get(k)) {
                        at.push(k);
                        rays.push((p, [-n[0], -n[1], -n[2]]));
                    }
                }
            }
            let Ok(t) = crate::exact::wall_thickness(bytes, &rays) else {
                continue;
            };
            for (k, t) in at.into_iter().zip(t) {
                out[k] = t.is_finite().then_some(t);
            }
        }
        out
    }

    /// The exact unit surface normal per vertex of `shaded` (None: not analysed, or none).
    pub fn normals(&self, objects: &[Object], shaded: &Shaded) -> Vec<Option<P3>> {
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
                out[k] = (n != [0.0; 3]).then_some(n);
            }
        }
        out
    }

    /// [`Draft::angles`] as colours; ThicknessAnalysis' [`thickness_colour`]s.
    pub fn colors(&self, objects: &[Object], shaded: &Shaded) -> Vec<Option<[f32; 4]>> {
        if self.thickness {
            return self
                .thicknesses(objects, shaded)
                .into_iter()
                .map(|t| t.map(|t| thickness_colour(t, self.min, self.max)))
                .collect();
        }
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

    /// Thickness: red at or below the minimum, white beyond the maximum, blue at it.
    #[test]
    fn thickness_colours() {
        assert_eq!(thickness_colour(1.0, 1.0, 5.0), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(thickness_colour(0.2, 1.0, 5.0), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(thickness_colour(5.0, 1.0, 5.0), [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(thickness_colour(5.5, 1.0, 5.0), [1.0; 4]);
        assert_eq!(thickness_colour(3.0, 1.0, 5.0), [0.0, 1.0, 0.0, 1.0]);
    }
}
