//! SPDX-License-Identifier: GPL-3.0-or-later
//! HatchScale (#1752): the document's model space hatch scale.
//!
//! MEASURED (commands/hatch.htm#HatchScale): "The HatchScale command sets the scale factor
//! of hatch patterns in model viewports. This command changes hatch scaling settings in
//! document properties." Steps: "Specify the hatch scale value." Option Scaling =
//! Enabled / Disabled / Toggle. MEASURED (documentproperties/hatch.htm): "Hatch patterns in
//! model viewports are scaled by the Model space hatch scale value"; Disabled: "Hatch
//! patterns will not scale."
//!
//! No hatch object changes: each keeps its own pattern scale, rotation and exact boundary;
//! only the display multiplies the pattern by the document scale. One Undo step; a run
//! that changes nothing records none.
//!
//! OURS: the wording; the setting is kept as reserved document text (host_document
//! `HATCH_SCALING_KEY`).
use super::*;

impl App {
    fn hatch_scaling_now(&self) -> (bool, f64) {
        self.history
            .authority
            .as_ref()
            .map_or((true, 1.0), |a| a.doc.hatch_scaling())
    }

    /// The run starts at the value step with the document's settings.
    pub(super) fn hatch_scale_begin(&mut self, mut r: Running) -> Changed {
        r.hatch_scaling = self.hatch_scaling_now().0;
        self.crv_tool = Some(r);
        self.ask_curve_tool();
        quiet()
    }

    /// MEASURED step wording "hatch scale value"; OURS: the default in angle brackets.
    pub(super) fn hatch_scale_prompt(&self) -> String {
        let s = self.hatch_scaling_now().1;
        format!(
            "Hatch scale <{}>:",
            narwhal_pure_core::coords_message::py_format_g(s)
        )
    }

    /// Scaling=Enabled|Disabled|Toggle (a bare click toggles).
    pub(super) fn hatch_scale_option(&mut self, value: Option<String>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let v = value.as_deref().map(str::to_ascii_lowercase);
        r.hatch_scaling = match v.as_deref() {
            None | Some("toggle") | Some("t") => !r.hatch_scaling,
            Some("enabled") | Some("e") | Some("yes") | Some("on") => true,
            Some("disabled") | Some("d") | Some("no") | Some("off") => false,
            Some(_) => {
                return self.curve_tool_say(
                    "HatchScale: Scaling is Enabled, Disabled or Toggle".into(),
                    false,
                )
            }
        };
        self.ask_curve_tool();
        quiet()
    }

    /// A typed scale; Enter keeps the current one (and applies a Scaling change).
    pub(super) fn hatch_scale_input(&mut self, text: &str) -> Changed {
        let (was_on, was_scale) = self.hatch_scaling_now();
        let scale = if text.is_empty() {
            was_scale
        } else {
            match text.parse::<f64>() {
                Ok(v) => v,
                Err(_) => return self.curve_tool_say(format!("Unknown answer \"{text}\""), false),
            }
        };
        if !(scale.is_finite() && scale > 0.0) {
            return self.curve_tool_say("HatchScale: the scale must be above zero".into(), false);
        }
        let on = self.crv_tool.as_ref().expect("running").hatch_scaling;
        if (on, scale) == (was_on, was_scale) {
            return self.curve_tool_end("HatchScale: nothing to change".into(), false);
        }
        let a = self.history.authority.as_mut().expect("authority");
        let mut t = a.doc.begin("HatchScale");
        if let Err(e) = t.set_hatch_scaling(on, scale) {
            t.cancel();
            return self.curve_tool_end(format!("HatchScale: {}", e.message()), false);
        }
        t.commit();
        if let Err(e) = self.history.refresh_all(&mut self.scene.doc) {
            return self.curve_tool_end(format!("HatchScale: {e}"), false);
        }
        self.scene.rebuild();
        let state = if on { "enabled" } else { "disabled" };
        self.curve_tool_end(
            format!(
                "HatchScale: hatch scale {}, scaling {state}",
                narwhal_pure_core::coords_message::py_format_g(scale)
            ),
            true,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    use narwhal_host_document::annotation::HatchSettings;

    fn hatch_settings(a: &App) -> HatchSettings {
        let d = &a.history.authority.as_ref().unwrap().doc;
        let o = d.objects().last().unwrap().id;
        d.annotation_info(o).unwrap().hatch.unwrap()
    }

    fn scaling(a: &App) -> (bool, f64) {
        a.history.authority.as_ref().unwrap().doc.hatch_scaling()
    }

    /// The drawn pattern edges of the last object (a Grid hatch on a 4x4 square).
    fn pattern_edges(a: &App) -> usize {
        match a.scene.doc.objects.last().map(|o| &o.geometry) {
            Some(Geometry::Brep { edges, .. }) => edges.len() - 1,
            _ => panic!("{:?}", a.hud.cmd.transcript()),
        }
    }

    fn grid_hatch() -> App {
        let dir = std::env::temp_dir().join(format!("nw-hatch-scale-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("grid.3dm");
        narwhal_host_document::testing::write_structures_fixture(&path).unwrap();
        let mut a = app();
        typed(&mut a, &format!("Open {}\n", path.display()));
        let n = a.scene.doc.objects.len();
        typed(&mut a, "Polyline\nw0,0,0\nw4,0,0\nw4,4,0\nw0,4,0\nC\n");
        a.scene.selected = vec![n as u32];
        typed(&mut a, "Hatch\nPattern=Grid\n\n");
        a.scene.selected.clear();
        a
    }

    /// HatchBase (#1902): the selected Grid hatch's pattern base moves to the picked
    /// point projected to the hatch plane (z dropped), its settings and boundary stay,
    /// its drawn pattern lines move with it; ONE Undo step that restores it. With nothing
    /// selected, Enter at the hatch prompt cancels without a step.
    #[test]
    fn hatch_base_moves_the_pattern_origin_in_one_undo() {
        if !narwhal_host_document::opennurbs_available() {
            return;
        }
        let mut a = grid_hatch();
        let base = |a: &App| {
            let d = &a.history.authority.as_ref().unwrap().doc;
            let o = d.objects().last().unwrap().id;
            d.annotation_info(o).unwrap().points
        };
        let drawn = |a: &App| format!("{:?}", a.scene.doc.objects.last().unwrap().geometry);
        let undos = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let (was, lines, steps) = (hatch_settings(&a), drawn(&a), undos(&a));
        assert_eq!(
            base(&a),
            vec![[0.0, 0.0, 0.0]],
            "openNURBS default: the plane origin"
        );
        a.scene.selected = vec![a.scene.doc.objects.len() as u32 - 1];
        typed(&mut a, "HatchBase\n");
        assert_eq!(a.hud.cmd.transcript().last().unwrap(), "Base point:");
        typed(&mut a, "0.3,0.2,5\n");
        assert_eq!(undos(&a), steps + 1, "{:?}", a.hud.cmd.transcript());
        let b = base(&a);
        assert!(
            (b[0][0] - 0.3).abs() < 1e-12 && (b[0][1] - 0.2).abs() < 1e-12 && b[0][2].abs() < 1e-12,
            "{b:?}"
        );
        assert_eq!(hatch_settings(&a), was, "pattern, rotation and scale stay");
        assert_ne!(drawn(&a), lines, "the pattern lines moved");
        typed(&mut a, "Undo\n");
        assert_eq!(base(&a), vec![[0.0, 0.0, 0.0]]);
        assert_eq!(drawn(&a), lines);
        a.scene.selected.clear();
        typed(&mut a, "HatchBase\n");
        assert_eq!(
            a.hud.cmd.transcript().last().unwrap(),
            "Select hatches. Press Enter when done:"
        );
        typed(&mut a, "\n");
        assert_eq!(undos(&a), steps, "cancelled: no step");
    }

    #[test]
    fn hatch_scale_sets_the_document_scale_and_redraws_patterns_in_one_undo() {
        if !narwhal_host_document::opennurbs_available() {
            return;
        }
        let mut a = grid_hatch();
        let was = hatch_settings(&a);
        let dense = pattern_edges(&a);
        assert_eq!(scaling(&a), (true, 1.0), "MEASURED default: enabled at 1");
        typed(&mut a, "HatchScale\n");
        let p = a.curve_tool_prompt().unwrap();
        assert!(
            p.contains("Hatch scale <1>") && p.contains("Scaling=Enabled"),
            "{p}"
        );
        typed(&mut a, "1.5\n");
        assert!(a.crv_tool.is_none(), "{:?}", a.hud.cmd.transcript());
        assert_eq!(scaling(&a), (true, 1.5));
        assert_eq!(hatch_settings(&a), was, "the hatch object is untouched");
        let sparse = pattern_edges(&a);
        assert!(
            sparse > 0 && sparse < dense,
            "a 1.5x pattern draws fewer lines: {sparse} vs {dense}"
        );
        // Disabled: patterns do not scale, the stored scale is kept.
        typed(&mut a, "HatchScale\nScaling=Toggle\n\n");
        assert_eq!(scaling(&a), (false, 1.5));
        assert_eq!(
            pattern_edges(&a),
            dense,
            "disabled draws at the hatch's own scale"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(scaling(&a), (true, 1.5), "one Undo step per run");
        assert_eq!(pattern_edges(&a), sparse);
        typed(&mut a, "Undo\n");
        assert_eq!(scaling(&a), (true, 1.0));
        assert_eq!(pattern_edges(&a), dense);
    }

    #[test]
    fn hatch_scale_refuses_bad_scales_and_records_nothing_unchanged() {
        if !narwhal_host_document::opennurbs_available() {
            return;
        }
        let mut a = grid_hatch();
        for bad in ["0", "-1"] {
            typed(&mut a, &format!("HatchScale\n{bad}\n"));
            let t = a.hud.cmd.transcript().join("\n");
            assert!(t.contains("the scale must be above zero"), "{t}");
            assert!(a.crv_tool.is_some(), "asks again");
            typed(&mut a, "\n");
        }
        assert_eq!(scaling(&a), (true, 1.0));
        typed(&mut a, "HatchScale\nScaling=Disabled\nScaling=Enabled\n1\n");
        let t = a.hud.cmd.transcript();
        assert!(t.last().unwrap().contains("nothing to change"), "{t:?}");
        assert!(a.crv_tool.is_none());
    }
}
