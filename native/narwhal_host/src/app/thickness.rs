// SPDX-License-Identifier: GPL-3.0-or-later
//! ThicknessAnalysis / ThicknessAnalysisOff (#1864), run by the host (`shape_cmds` picks
//! the objects): closed solids are false-coloured by their wall thickness. MEASURED,
//! reference help: "For every vertex in the analysis mesh the distance from a vertex to
//! the 'other side' of the mesh is calculated"; red at or below the minimum distance,
//! white beyond the maximum, red to blue between; "a report ... lists the number of
//! vertices tested and the percentage of vertices with distances less than or equal to
//! the minimum distance, between the minimum and maximum distances, and beyond the
//! maximum distance". ThicknessAnalysisOff turns the display off.
//!
//! The distance is measured on the EXACT solid (`crate::exact::wall_thickness`: a ray from
//! each display vertex along its exact inward normal, to the next exact face), only the
//! colours go on the display mesh. Display only: no geometry change, no Undo step.
//!
//! OURS (flagged): MinDistance=1 MaxDistance=5 by default, typed at the object prompt
//! (Enter with nothing selected applies them to the objects shown); `Off` typed there is
//! ThicknessAnalysisOff; it shares the draft angle analysis' colours, so one analysis is
//! shown at a time. Open surfaces and polysurfaces are refused by name; meshes,
//! ShowEdgesAndIsocurves and AdjustMesh are not implemented yet. The reference's
//! "continue for another 6 minutes" prompt is not needed: the query does not stall.

use super::draft_angle::number;
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;

pub(super) const NAME: &str = "ThicknessAnalysis";

impl App {
    pub(super) fn thickness_prompt(&self) -> String {
        let [lo, hi] = self.draft_angle.thick;
        format!(
            "Select closed solids for thickness analysis ( MinDistance={} MaxDistance={} Off ). \
             Press Enter when done",
            number(lo),
            number(hi)
        )
    }

    /// A word typed at the prompt; Err is the message. Ok(true): Off was typed.
    pub(super) fn thickness_option(&mut self, word: &str) -> Result<bool, String> {
        let (name, value) = word.split_once('=').unwrap_or((word, ""));
        let name = name.trim();
        let distance = || match value.trim().parse::<f64>() {
            Ok(d) if d >= 0.0 && d.is_finite() => Ok(d),
            _ => Err(format!("{NAME}: type a distance of 0 or more, as {name}=2")),
        };
        let [lo, hi] = &mut self.draft_angle.thick;
        match name.to_ascii_lowercase().as_str() {
            "off" => return Ok(true),
            "mindistance" => {
                let d = distance()?;
                if d >= *hi {
                    return Err(format!("{NAME}: MinDistance must be below MaxDistance"));
                }
                *lo = d;
            }
            "maxdistance" => {
                let d = distance()?;
                if d <= *lo {
                    return Err(format!("{NAME}: MaxDistance must be above MinDistance"));
                }
                *hi = d;
            }
            "showedgesandisocurves" | "adjustmesh" => {
                return Err(format!("{NAME}: {name} is not implemented yet"));
            }
            _ => return Err(format!("{NAME}: unknown option {word:?}")),
        }
        Ok(false)
    }

    /// The analysis on `names` (added to those shown; none: the options are applied again).
    /// Any object that cannot be analysed refuses the whole run by name. The report.
    pub(super) fn thickness_add(&mut self, names: &[String]) -> String {
        let mut added = Vec::new();
        for n in names {
            let Some(o) = self.scene.doc.objects.iter().find(|o| &o.id_string() == n) else {
                return format!("{NAME}: {n} is no longer in the document");
            };
            let id = hd::Id(o.id);
            let why = match o.geometry {
                Geometry::Solid(_) => match self.exact_shape(id) {
                    // No rays: the kernel only checks it is one closed solid.
                    Ok(bytes) => crate::exact::wall_thickness(&bytes, &[])
                        .err()
                        .map(|e| format!("is {e}; open surfaces and polysurfaces are refused")),
                    Err(e) => Some(e),
                },
                Geometry::Mesh { .. } => Some("is a mesh; meshes are not implemented yet".into()),
                Geometry::Brep { .. } => {
                    Some("is not a closed solid; open surfaces and polysurfaces are refused".into())
                }
                _ => Some("is not a closed solid".into()),
            };
            if let Some(why) = why {
                return format!("{NAME}: '{}' {why}", self.label_of(id));
            }
            added.push(id);
        }
        // OURS: one analysis at a time; the thickness replaces the draft angle and
        // curvature colours.
        if !self.draft_angle.thickness {
            self.draft_angle.ids.clear();
            self.draft_angle.emap = false;
            self.draft_angle.thickness = true;
        }
        self.curvature_analysis_leave(&added);
        for id in added {
            if !self.draft_angle.ids.contains(&id) {
                self.draft_angle.ids.push(id);
            }
        }
        self.draft_angle.stamp = None;
        self.draft_angle_refresh();
        let k = self.draft_angle.ids.len();
        let [lo, hi] = self.draft_angle.thick;
        let mut msg = format!("{NAME}: {k} object{} shown", if k == 1 { "" } else { "s" });
        if let Some(draft) = &self.scene.draft {
            let t: Vec<f64> = draft
                .thicknesses(&self.scene.doc.objects, &self.scene.shaded)
                .into_iter()
                .flatten()
                .collect();
            if !t.is_empty() {
                let n = t.len() as f64;
                let share = |f: &dyn Fn(f64) -> bool| {
                    format!(
                        "{:.1}",
                        100.0 * t.iter().filter(|&&x| f(x)).count() as f64 / n
                    )
                };
                let (min, max) = t
                    .iter()
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &x| {
                        (a.min(x), b.max(x))
                    });
                msg += &format!(
                    "; {} vertices tested: {}% <= {}, {}% between, {}% > {}; thickness {} to {}",
                    t.len(),
                    share(&|x| x <= lo),
                    number(lo),
                    share(&|x| x > lo && x <= hi),
                    share(&|x| x > hi),
                    number(hi),
                    number(min),
                    number(max)
                );
            }
        }
        msg + &format!(
            " (MinDistance={} MaxDistance={}; colours in shaded views)",
            number(lo),
            number(hi)
        )
    }

    /// ThicknessAnalysisOff: the thickness colours are removed (the draft angle's stay).
    pub(super) fn thickness_off(&mut self) -> Changed {
        self.hud.cmd.set_last("ThicknessAnalysisOff");
        let on = self.draft_angle.thickness && !self.draft_angle.ids.is_empty();
        let msg = if on {
            "ThicknessAnalysisOff: thickness analysis off"
        } else {
            "ThicknessAnalysisOff: no thickness analysis is shown"
        };
        if self.draft_angle.thickness {
            self.draft_angle.ids.clear();
            self.draft_angle.thickness = false;
            self.draft_angle.stamp = None;
            self.draft_angle_refresh();
        }
        self.hud.cmd.message(msg);
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// A 10 x 10 x 2 slab: every vertex of the top and bottom faces measures 2 (exact),
    /// the sides 10; nothing in the document or its Undo history changes; Off removes it.
    #[test]
    fn slab_measures_two_and_off_removes() {
        if !cfg!(feature = "exact") {
            return;
        }
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n10,10,0\n2\n");
        let objects = a.scene.doc.objects.clone();
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        a.scene.selected = vec![0];
        typed(&mut a, "ThicknessAnalysis\n");
        let said = last(&a);
        assert!(
            said.starts_with("ThicknessAnalysis: 1 object shown; "),
            "{said}"
        );
        assert!(said.contains("thickness 2 to 10"), "{said}");
        // New options, Enter with nothing selected: applied to the object shown.
        a.scene.selected.clear();
        typed(
            &mut a,
            "ThicknessAnalysis\nMinDistance=1.5\nMaxDistance=3\n\n",
        );
        let said = last(&a);
        assert!(said.contains("MinDistance=1.5 MaxDistance=3"), "{said}");
        assert!(
            said.starts_with("ThicknessAnalysis: 1 object shown; "),
            "{said}"
        );
        let draft = a.scene.draft.clone().expect("shown");
        assert!(draft.thickness);
        let t = draft.thicknesses(&a.scene.doc.objects, &a.scene.shaded);
        let normals = draft.normals(&a.scene.doc.objects, &a.scene.shaded);
        let (mut caps, mut sides) = (0, 0);
        for (t, n) in t.iter().zip(&normals) {
            let (Some(t), Some(n)) = (t, n) else { continue };
            if n[2].abs() > 0.99 {
                assert!((t - 2.0).abs() < 1e-6, "cap vertex {n:?}: {t}");
                caps += 1;
            } else {
                assert!((t - 10.0).abs() < 1e-6, "side vertex {n:?}: {t}");
                sides += 1;
            }
        }
        assert!(caps >= 8 && sides >= 16, "{caps} {sides}");
        let colours = a
            .scene
            .upload_input(crate::render::Mode::Shaded)
            .analysis
            .to_vec();
        assert!(
            colours.iter().flatten().any(|c| c == &[1.0; 4]),
            "10 > 3: white"
        );
        assert!(
            colours
                .iter()
                .flatten()
                .any(|c| c != &[1.0; 4] && c != &[1.0, 0.0, 0.0, 1.0]),
            "2 is between 1.5 and 3: ramp coloured"
        );
        assert_eq!(a.scene.doc.objects, objects, "display only");
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undos
        );
        typed(&mut a, "ThicknessAnalysisOff\n");
        assert_eq!(last(&a), "ThicknessAnalysisOff: thickness analysis off");
        assert!(a.scene.draft.is_none());
    }

    /// EMap and ThicknessAnalysis are one analysis at a time: each replaces the other.
    #[test]
    fn emap_and_thickness_replace_each_other() {
        if !cfg!(feature = "exact") {
            return;
        }
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n10,10,0\n2\n");
        a.scene.selected = vec![0];
        typed(&mut a, "ThicknessAnalysis\n");
        a.scene.selected = vec![0];
        typed(&mut a, "EMap\n");
        assert!(a.draft_angle.emap && !a.draft_angle.thickness);
        assert!(a
            .scene
            .draft
            .as_ref()
            .is_some_and(|d| d.emap && !d.thickness));
        a.scene.selected = vec![0];
        typed(&mut a, "ThicknessAnalysis\n");
        assert!(a.draft_angle.thickness && !a.draft_angle.emap);
        assert!(a
            .scene
            .draft
            .as_ref()
            .is_some_and(|d| d.thickness && !d.emap));
    }

    /// An open surface is refused by name, with nothing shown or changed.
    #[test]
    fn open_surface_is_refused() {
        if !cfg!(feature = "exact") {
            return;
        }
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n4,4,0\n");
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        let objects = a.scene.doc.objects.clone();
        a.scene.selected = (0..objects.len() as u32).collect();
        typed(&mut a, "ThicknessAnalysis\n");
        let said = last(&a);
        assert!(said.contains("is not a closed solid"), "{said}");
        assert!(a.scene.draft.is_none());
        assert_eq!(a.scene.doc.objects, objects);
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undos
        );
    }

    /// Options: the range is checked and unknown or missing ones are said.
    #[test]
    fn options() {
        let mut a = app();
        assert_eq!(
            a.thickness_option("MaxDistance=0.5"),
            Err(format!("{NAME}: MaxDistance must be above MinDistance"))
        );
        assert_eq!(a.thickness_option("MinDistance=0.5"), Ok(false));
        assert_eq!(a.thickness_option("MaxDistance=9"), Ok(false));
        assert_eq!(a.draft_angle.thick, [0.5, 9.0]);
        assert_eq!(a.thickness_option("off"), Ok(true));
        assert!(a
            .thickness_option("AdjustMesh")
            .unwrap_err()
            .contains("not implemented yet"));
    }
}
