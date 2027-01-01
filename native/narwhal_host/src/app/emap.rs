// SPDX-License-Identifier: GPL-3.0-or-later
//! EMap / EMapOff (#1820), run by the host (`shape_cmds` picks the objects): surfaces and
//! polysurfaces are shaded by an environment reflected along their exact surface normals,
//! to judge smoothness (MEASURED, help: "visually evaluates surface smoothness using an
//! image reflected in the surface"; EMapOff "turns off environment map display"). Display
//! only: the render mesh is coloured, no geometry changes and no Undo step.
//!
//! OURS (flagged): the environment is built in (`crate::draft::environment`: floor, sky and
//! strip lights fixed in world space, so it does not turn with the view); choosing an image
//! (Browse), BlendWithRenderColor, ShowEdgesAndIsocurves and AdjustMesh are not
//! implemented yet and say so; `Off` typed at the prompt is EMapOff. It shares the draft
//! angle analysis' per-vertex colours, so one of the two is shown at a time. Meshes are
//! not implemented yet.

use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;

pub(super) const NAME: &str = "EMap";

pub(super) const PROMPT: &str = "Select surfaces or polysurfaces for environment map display \
     ( Off ). Press Enter when done";

impl App {
    /// A word typed at EMap's prompt; Err is the message. Ok(true): EMapOff was typed.
    pub(super) fn emap_option(&mut self, word: &str) -> Result<bool, String> {
        let name = word.split_once('=').map_or(word, |(n, _)| n).trim();
        match name.to_ascii_lowercase().as_str() {
            "off" => Ok(true),
            "browse" | "blendwithrendercolor" | "showedgesandisocurves" | "adjustmesh" => {
                Err(format!("{NAME}: {name} is not implemented yet"))
            }
            _ => Err(format!("{NAME}: unknown option {word:?}")),
        }
    }

    /// EMap on `names` (added to those already shown); any object that cannot be shown
    /// refuses the whole run by name. The message.
    pub(super) fn emap_add(&mut self, names: &[String]) -> String {
        let mut added = Vec::new();
        for n in names {
            let Some(o) = self.scene.doc.objects.iter().find(|o| &o.id_string() == n) else {
                return format!("{NAME}: {n} is no longer in the document");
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
            if let Some(why) = why {
                return format!("{NAME}: '{}' {why}", self.label_of(id));
            }
            added.push(id);
        }
        // OURS: one analysis at a time; EMap replaces the draft angle and curvature colours.
        self.curvature_analysis_leave(&added);
        if !self.draft_angle.emap {
            self.draft_angle.ids.clear();
            self.draft_angle.thickness = false;
            self.draft_angle.emap = true;
        }
        for id in added {
            if !self.draft_angle.ids.contains(&id) {
                self.draft_angle.ids.push(id);
            }
        }
        self.draft_angle.stamp = None;
        self.draft_angle_refresh();
        let k = self.draft_angle.ids.len();
        format!(
            "{NAME}: {k} object{} shown (built-in environment; colours in shaded views)",
            if k == 1 { "" } else { "s" }
        )
    }

    /// EMapOff: the environment colours are removed (the draft angle's stay).
    pub(super) fn emap_off(&mut self) -> Changed {
        self.hud.cmd.set_last("EMapOff");
        let on = self.draft_angle.emap && !self.draft_angle.ids.is_empty();
        let msg = if on {
            "EMapOff: environment map display off"
        } else {
            "EMapOff: no environment map is shown"
        };
        if self.draft_angle.emap {
            self.draft_angle.ids.clear();
            self.draft_angle.emap = false;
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

    fn colours(a: &App) -> Vec<Option<[f32; 4]>> {
        a.scene
            .upload_input(crate::render::Mode::Shaded)
            .analysis
            .to_vec()
    }

    /// A box: every vertex is coloured by the environment along its face's normal (the
    /// top sky, the sides the horizon, the bottom the floor); the document and its Undo
    /// history stay; EMapOff (and Off at the prompt) removes the colours.
    #[test]
    fn emap_on_a_box_shades_and_off_removes() {
        if !cfg!(feature = "exact") {
            return;
        }
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n2,2,0\n2\n");
        let objects = a.scene.doc.objects.clone();
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        a.scene.selected = vec![0];
        typed(&mut a, "EMap\n");
        assert_eq!(
            last(&a),
            "EMap: 1 object shown (built-in environment; colours in shaded views)"
        );
        let c = colours(&a);
        assert_eq!(c.len(), a.scene.shaded.positions.len());
        let env = crate::draft::environment;
        for n in [[0., 0., 1.], [1., 0., 0.], [0., 0., -1.]] {
            assert!(c.contains(&Some(env(n))), "{n:?}");
        }
        assert!(c.iter().all(Option::is_some), "every vertex of the box");
        assert_eq!(a.scene.doc.objects, objects, "display only");
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undos
        );

        // The draft angle analysis replaces it, and EMapOff then leaves that alone.
        a.scene.selected = vec![0];
        typed(&mut a, "DraftAngleAnalysis\n");
        assert!(!colours(&a).contains(&Some(env([0., 0., 1.]))));
        typed(&mut a, "EMapOff\n");
        assert_eq!(last(&a), "EMapOff: no environment map is shown");
        assert!(a.draft_angle.on(), "the draft angle colours stay");
        typed(&mut a, "DraftAngleAnalysisOff\n");

        a.scene.selected = vec![0];
        typed(&mut a, "EMap\n");
        typed(&mut a, "EMapOff\n");
        assert_eq!(last(&a), "EMapOff: environment map display off");
        assert!(a.scene.draft.is_none());
        assert!(colours(&a).is_empty());

        // Off typed at the prompt.
        a.scene.selected = vec![0];
        typed(&mut a, "EMap\n");
        a.scene.selected.clear();
        typed(&mut a, "EMap\nOff\n");
        assert_eq!(last(&a), "EMapOff: environment map display off");
        assert!(colours(&a).is_empty());
        assert_eq!(a.scene.doc.objects, objects);
    }

    /// Other kinds of object and the options not there yet are refused by name.
    #[test]
    fn emap_refuses_by_name() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "EMap\n");
        assert!(
            last(&a).ends_with("is not a surface or polysurface"),
            "{}",
            last(&a)
        );
        assert!(a.scene.draft.is_none());
        a.scene.selected.clear();
        typed(&mut a, "EMap\n");
        assert_eq!(a.prompt(), PROMPT);
        for (word, why) in [
            ("Browse", "EMap: Browse is not implemented yet"),
            ("AdjustMesh", "EMap: AdjustMesh is not implemented yet"),
            ("Zebra", "unknown option \"Zebra\""),
        ] {
            typed(&mut a, &format!("{word}\n"));
            assert!(
                a.hud.cmd.transcript().iter().any(|l| l.contains(why)),
                "{word}: {:?}",
                a.hud.cmd.transcript()
            );
        }
        assert!(a.scene.draft.is_none());
    }
}
