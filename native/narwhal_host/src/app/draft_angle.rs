// SPDX-License-Identifier: GPL-3.0-or-later
//! DraftAngleAnalysis / DraftAngleAnalysisOff (#1700), run by the host (`shape_cmds` picks
//! the objects). Surfaces and polysurfaces are false-coloured by the angle of their exact
//! surface normals to the pull direction (`crate::draft`). Display only: no geometry
//! change and no Undo step.
//!
//! OURS: the default range is MinAngle=-5 MaxAngle=5 (red to blue), the default direction
//! the Z axis of the active viewport's construction plane when the command runs; the
//! options are typed at the object prompt, and Enter with nothing selected applies them to
//! the objects already shown. The colours appear in views that shade faces.

use super::{App, Changed};
use crate::document::Geometry;
use crate::draft::Draft;
use crate::tess::P3;
use narwhal_host_document as hd;
use std::sync::Arc;

const NAME: &str = "DraftAngleAnalysis";

/// The analysis' options and objects.
pub(super) struct DraftAngle {
    min: f64,
    max: f64,
    /// The typed direction; None: the CPlane Z axis.
    typed: Option<P3>,
    /// The direction in use (set when the analysis is applied).
    direction: P3,
    pub(super) ids: Vec<hd::Id>,
    /// The document revision the shapes were read at (None: read them again).
    pub(super) stamp: Option<u64>,
    /// EMap (#1820) is shown on `ids` in place of the draft angle (one analysis at a time).
    pub(super) emap: bool,
    /// ThicknessAnalysis (#1864) is shown on `ids` in place of the draft angle (one
    /// analysis at a time), over `thick` = [MinDistance, MaxDistance].
    pub(super) thickness: bool,
    pub(super) thick: [f64; 2],
}

impl Default for DraftAngle {
    fn default() -> Self {
        Self {
            min: -5.0,
            max: 5.0,
            typed: None,
            direction: [0.0, 0.0, 1.0],
            ids: Vec::new(),
            stamp: None,
            emap: false,
            thickness: false,
            // OURS: 1 to 5 units.
            thick: [1.0, 5.0],
        }
    }
}

pub(super) fn number(n: f64) -> String {
    let text = format!("{n:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0" } else { text }.to_string()
}

fn vector(v: P3) -> String {
    v.map(number).join(",")
}

impl DraftAngle {
    /// Whether colours are shown.
    pub(super) fn on(&self) -> bool {
        !self.ids.is_empty() && !self.emap && !self.thickness
    }
}

impl App {
    fn draft_angle_options(&self) -> String {
        let d = &self.draft_angle;
        format!(
            "MinAngle={} MaxAngle={} Direction={}",
            number(d.min),
            number(d.max),
            d.typed.map_or_else(|| "CPlane".to_string(), vector)
        )
    }

    pub(super) fn draft_angle_prompt(&self) -> String {
        format!(
            "Select surfaces or polysurfaces for draft angle analysis ( {} ). \
             Press Enter when done",
            self.draft_angle_options()
        )
    }

    /// A typed option; Err is the message.
    pub(super) fn draft_angle_option(&mut self, word: &str) -> Result<(), String> {
        let (name, value) = word.split_once('=').unwrap_or((word, ""));
        let value = value.trim();
        let angle = || match value.parse::<f64>() {
            Ok(a) if (-90.0..=90.0).contains(&a) => Ok(a),
            _ => Err(format!("{NAME}: type an angle from -90 to 90, as {name}=3")),
        };
        match name.trim().to_ascii_lowercase().as_str() {
            "minangle" => {
                let a = angle()?;
                if a >= self.draft_angle.max {
                    return Err(format!("{NAME}: MinAngle must be below MaxAngle"));
                }
                self.draft_angle.min = a;
            }
            "maxangle" => {
                let a = angle()?;
                if a <= self.draft_angle.min {
                    return Err(format!("{NAME}: MaxAngle must be above MinAngle"));
                }
                self.draft_angle.max = a;
            }
            "direction" if value.eq_ignore_ascii_case("cplane") => self.draft_angle.typed = None,
            "direction" => {
                let v: Vec<f64> = value
                    .split(',')
                    .filter_map(|c| c.trim().parse().ok())
                    .collect();
                let length = v.iter().map(|c| c * c).sum::<f64>().sqrt();
                if v.len() != 3
                    || value.split(',').count() != 3
                    || length <= 1e-12
                    || length.is_nan()
                {
                    return Err(format!(
                        "{NAME}: type Direction=x,y,z (not all zero) or Direction=CPlane"
                    ));
                }
                self.draft_angle.typed = Some([v[0] / length, v[1] / length, v[2] / length]);
            }
            _ => return Err(format!("{NAME}: unknown option {word:?}")),
        }
        Ok(())
    }

    /// The object named `n` when its faces can be false-coloured, or the message why not.
    pub(super) fn analysis_target(&self, name: &str, n: &str) -> Result<hd::Id, String> {
        let Some(o) = self.scene.doc.objects.iter().find(|o| o.id_string() == n) else {
            return Err(format!("{name}: {n} is no longer in the document"));
        };
        let id = hd::Id(o.id);
        let why = match o.geometry {
            Geometry::Solid(_) => self.exact_shape(id).err(),
            Geometry::Mesh { .. } => Some("is a mesh; meshes are not implemented yet".into()),
            Geometry::Brep { .. } => {
                Some("has no exact display; this surface form is not implemented yet".into())
            }
            _ => Some("is not a surface or polysurface".into()),
        };
        match why {
            Some(why) => Err(format!("{name}: '{}' {why}", self.label_of(id))),
            None => Ok(id),
        }
    }

    /// Another analysis takes `ids` over.
    pub(super) fn draft_angle_leave(&mut self, ids: &[hd::Id]) {
        self.draft_angle.ids.retain(|id| !ids.contains(id));
        self.draft_angle.stamp = None;
        self.draft_angle_refresh();
    }

    /// The analysis on `names` (added to those already shown), or why not: any object
    /// that cannot be analysed refuses the whole run by name. The message.
    pub(super) fn draft_angle_add(&mut self, names: &[String]) -> String {
        let mut added = Vec::new();
        for n in names {
            match self.analysis_target(NAME, n) {
                Ok(id) => added.push(id),
                Err(e) => return e,
            }
        }
        // OURS: one analysis at a time; the draft angle replaces EMap's colours.
        if self.draft_angle.emap {
            self.draft_angle.emap = false;
            self.draft_angle.ids.clear();
        }
        // OURS: one analysis at a time; the draft angle replaces the thickness colours.
        if self.draft_angle.thickness {
            self.draft_angle.thickness = false;
            self.draft_angle.ids.clear();
        }
        self.curvature_analysis_leave(&added);
        for id in added {
            if !self.draft_angle.ids.contains(&id) {
                self.draft_angle.ids.push(id);
            }
        }
        let z = self.scene.camera().cplane[3];
        self.draft_angle.direction = self.draft_angle.typed.unwrap_or(z);
        self.draft_angle.stamp = None;
        self.draft_angle_refresh();
        let k = self.draft_angle.ids.len();
        let mut msg = format!("{NAME}: {k} object{} shown", if k == 1 { "" } else { "s" });
        if let Some(draft) = &self.scene.draft {
            let angles = draft.angles(&self.scene.doc.objects, &self.scene.shaded);
            let (lo, hi) = angles
                .iter()
                .flatten()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &a| {
                    (lo.min(a), hi.max(a))
                });
            if lo <= hi {
                msg += &format!("; draft angles {} to {} degrees", number(lo), number(hi));
            }
        }
        msg + &format!(
            " (MinAngle={} MaxAngle={} Direction={}; colours in shaded views)",
            number(self.draft_angle.min),
            number(self.draft_angle.max),
            vector(self.draft_angle.direction)
        )
    }

    /// DraftAngleAnalysisOff: the colours are removed.
    pub(super) fn draft_angle_off(&mut self) -> Changed {
        self.hud.cmd.set_last("DraftAngleAnalysisOff");
        let msg = if self.draft_angle.on() {
            "DraftAngleAnalysisOff: draft angle colours off"
        } else {
            "DraftAngleAnalysisOff: no draft angle analysis is on"
        };
        if self.draft_angle.emap {
            // EMap's colours stay.
            self.hud.cmd.message(msg);
            return Changed::default();
        }
        if self.draft_angle.thickness {
            // The thickness colours stay.
            self.hud.cmd.message(msg);
            return Changed::default();
        }
        self.draft_angle.ids.clear();
        self.draft_angle.stamp = None;
        self.draft_angle_refresh();
        self.hud.cmd.message(msg);
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    /// The scene's analysis, re-made from the document when it changed.
    pub(super) fn draft_angle_refresh(&mut self) {
        if self.draft_angle.ids.is_empty() {
            self.scene.draft = None;
            return;
        }
        let revision = self
            .history
            .authority
            .as_ref()
            .map_or(0, |a| a.doc.revision());
        if self.draft_angle.stamp == Some(revision) {
            return;
        }
        let objects = self
            .draft_angle
            .ids
            .iter()
            .filter_map(|&id| Some((id.0, self.exact_shape(id).ok()?)))
            .collect();
        self.scene.draft = Some(Arc::new(Draft {
            direction: self.draft_angle.direction,
            min: if self.draft_angle.thickness {
                self.draft_angle.thick[0]
            } else {
                self.draft_angle.min
            },
            max: if self.draft_angle.thickness {
                self.draft_angle.thick[1]
            } else {
                self.draft_angle.max
            },
            objects,
            emap: self.draft_angle.emap,
            thickness: self.draft_angle.thickness,
        }));
        self.draft_angle.stamp = Some(revision);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// The angle per display vertex of the face spans of object 0, by face.
    fn by_face(a: &App) -> Vec<Vec<f64>> {
        let angles = a
            .scene
            .draft
            .as_ref()
            .unwrap()
            .angles(&a.scene.doc.objects, &a.scene.shaded);
        a.scene
            .shaded
            .face_spans
            .iter()
            .map(|s| {
                (s.start..s.start + s.len)
                    .map(|i| angles[i as usize].expect("a normal"))
                    .collect()
            })
            .collect()
    }

    fn all(face: &[f64], angle: f64) -> bool {
        !face.is_empty() && face.iter().all(|a| (a - angle).abs() < 1e-6)
    }

    /// A vertical cylinder: the side reads 0 degrees, the top 90, the bottom -90; the
    /// colours reach the upload, follow the options and go with Off. Nothing in the
    /// document or its Undo history changes.
    #[test]
    fn draft_angle_of_a_cylinder() {
        if !cfg!(feature = "exact") {
            return;
        }
        let mut a = app();
        typed(&mut a, "Cylinder\n0,0,0\n2\n4\n");
        let objects = a.scene.doc.objects.clone();
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        a.scene.selected = vec![0];
        typed(&mut a, "DraftAngleAnalysis\n");
        assert_eq!(
            last(&a),
            "DraftAngleAnalysis: 1 object shown; draft angles -90 to 90 degrees \
             (MinAngle=-5 MaxAngle=5 Direction=0,0,1; colours in shaded views)"
        );
        let faces = by_face(&a);
        assert_eq!(faces.len(), 3);
        for (angle, n) in [(0.0, 1), (90.0, 1), (-90.0, 1)] {
            assert_eq!(faces.iter().filter(|f| all(f, angle)).count(), n, "{angle}");
        }
        let colors = a.scene.upload_input(crate::render::Mode::Shaded).analysis;
        assert_eq!(colors.len(), a.scene.shaded.positions.len());
        for want in [[1., 0., 0., 1.], [0., 1., 0., 1.], [0., 0., 1., 1.]] {
            assert!(colors.contains(&Some(want)), "{want:?}");
        }
        assert_eq!(a.scene.doc.objects, objects, "display only");
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undos
        );

        // Options at the prompt; Enter with nothing selected applies them.
        a.scene.selected.clear();
        typed(&mut a, "DraftAngleAnalysis\n");
        assert_eq!(a.prompt(), a.draft_angle_prompt());
        typed(&mut a, "Direction=2,0,0\nMinAngle=-90\nMaxAngle=90\n\n");
        assert!(
            last(&a).contains("(MinAngle=-90 MaxAngle=90 Direction=1,0,0;"),
            "{}",
            last(&a)
        );
        let faces = by_face(&a);
        assert_eq!(faces.iter().filter(|f| all(f, 0.0)).count(), 2, "the caps");

        typed(&mut a, "DraftAngleAnalysisOff\n");
        assert_eq!(last(&a), "DraftAngleAnalysisOff: draft angle colours off");
        assert!(a.scene.draft.is_none());
        assert!(a
            .scene
            .upload_input(crate::render::Mode::Shaded)
            .analysis
            .is_empty());
        typed(&mut a, "DraftAngleAnalysisOff\n");
        assert_eq!(
            last(&a),
            "DraftAngleAnalysisOff: no draft angle analysis is on"
        );
    }

    /// A sphere: every vertex has a normal, the poles (where the parametrization is
    /// degenerate) included, and the angle there is the latitude: z/r = sin(angle).
    #[test]
    fn draft_angle_of_a_sphere_follows_latitude() {
        if !cfg!(feature = "exact") {
            return;
        }
        let mut a = app();
        typed(&mut a, "Sphere\n0,0,0\n2\n");
        a.scene.selected = vec![0];
        typed(&mut a, "DraftAngleAnalysis\n");
        let angles = a
            .scene
            .draft
            .as_ref()
            .unwrap()
            .angles(&a.scene.doc.objects, &a.scene.shaded);
        assert!(!angles.is_empty());
        for (p, angle) in a.scene.shaded.positions.iter().zip(&angles) {
            let want = (p[2] / 2.0).clamp(-1.0, 1.0).asin().to_degrees();
            let angle = angle.expect("a normal");
            assert!((angle - want).abs() < 0.05, "{p:?}: {angle} not {want}");
        }
    }

    /// Bad options and other kinds of object are refused by name; nothing is shown.
    #[test]
    fn draft_angle_refuses_by_name() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "DraftAngleAnalysis\n");
        assert!(
            last(&a).ends_with("is not a surface or polysurface"),
            "{}",
            last(&a)
        );
        assert!(a.scene.draft.is_none());
        a.scene.selected.clear();
        typed(&mut a, "DraftAngleAnalysis\n");
        for (word, why) in [
            ("MinAngle=7", "MinAngle must be below MaxAngle"),
            ("MaxAngle=200", "type an angle from -90 to 90"),
            ("Direction=0,0,0", "type Direction=x,y,z"),
            ("Zebra", "unknown option \"Zebra\""),
        ] {
            typed(&mut a, &format!("{word}\n"));
            assert!(
                a.hud.cmd.transcript().iter().any(|l| l.contains(why)),
                "{word}: {:?}",
                a.hud.cmd.transcript()
            );
        }
        assert_eq!((a.draft_angle.min, a.draft_angle.max), (-5.0, 5.0));
    }
}
