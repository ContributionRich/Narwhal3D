//! SPDX-License-Identifier: GPL-3.0-or-later
//! HatchScale (#1752): change the pattern scale of the picked hatches.
//!
//! Only the scale changes (host_document `set_hatch` keeps the pattern, the rotation and
//! the exact boundary curves). One Undo step for every hatch changed; a run that changes
//! nothing records none.
//!
//! OURS: the wording; objects that are not hatches among the picks are left out and told.
use super::*;
use narwhal_host_document::annotation::{AnnotationKind, HatchSettings};

impl App {
    /// The hatches among `ids`, with their settings.
    fn hatches_of(&self, ids: &[hd::Id]) -> Vec<(hd::Id, HatchSettings)> {
        let Some(a) = self.history.authority.as_ref() else {
            return Vec::new();
        };
        ids.iter()
            .filter_map(|&id| {
                let info = a.doc.annotation_info(id).ok()?;
                (info.kind == AnnotationKind::Hatch).then_some((id, info.hatch?))
            })
            .collect()
    }

    /// The object step answered.
    pub(super) fn hatch_scale_objects(&mut self, ids: Vec<hd::Id>) -> Changed {
        self.scene.selected.clear();
        let found: Vec<hd::Id> = self.hatches_of(&ids).into_iter().map(|h| h.0).collect();
        if found.is_empty() {
            return self.curve_tool_say("HatchScale: select hatches".into(), false);
        }
        let others = ids.len() - found.len();
        if others > 0 {
            self.hud.cmd.message(format!(
                "HatchScale: {others} object(s) that are not hatches left out"
            ));
        }
        self.crv_tool.as_mut().expect("running").set = found;
        self.ask_curve_tool();
        quiet()
    }

    /// A typed scale.
    pub(super) fn hatch_scale_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.curve_tool_cancel();
        }
        let Ok(scale) = text.parse::<f64>() else {
            return self.curve_tool_say(format!("Unknown answer \"{text}\""), false);
        };
        if !(scale.is_finite() && scale > 0.0) {
            return self.curve_tool_say("HatchScale: the scale must be above zero".into(), false);
        }
        let ids = self.crv_tool.as_ref().expect("running").set.clone();
        let edits: Vec<(hd::Id, HatchSettings)> = self
            .hatches_of(&ids)
            .into_iter()
            .filter(|(_, s)| s.scale != scale)
            .map(|(id, s)| (id, HatchSettings { scale, ..s }))
            .collect();
        if edits.is_empty() {
            return self.curve_tool_end("HatchScale: nothing to change".into(), false);
        }
        let a = self.history.authority.as_mut().expect("authority");
        let mut t = a.doc.begin("HatchScale");
        for (id, s) in &edits {
            if let Err(e) = t.set_hatch(*id, s) {
                t.cancel();
                return self.curve_tool_end(format!("HatchScale: {}", e.message()), false);
            }
        }
        t.commit();
        if let Err(e) = self.history.refresh_all(&mut self.scene.doc) {
            return self.curve_tool_end(format!("HatchScale: {e}"), false);
        }
        self.scene.rebuild();
        let n = edits.len();
        self.curve_tool_end(format!("HatchScale: {n} hatch(es) changed"), true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn hatch_settings(a: &App) -> HatchSettings {
        let d = &a.history.authority.as_ref().unwrap().doc;
        let o = d.objects().last().unwrap().id;
        d.annotation_info(o).unwrap().hatch.unwrap()
    }

    fn boundary(a: &App) -> Geometry {
        a.scene.doc.objects.last().unwrap().geometry.clone()
    }

    #[test]
    fn hatch_scale_changes_only_the_scale_in_one_undo() {
        if !narwhal_host_document::opennurbs_available() {
            return;
        }
        let mut a = app();
        typed(&mut a, "Polyline\nw0,0,0\nw4,0,0\nw4,4,0\nw0,4,0\nC\n");
        a.scene.selected = vec![0];
        typed(&mut a, "Hatch\n\n");
        let n = a.scene.doc.objects.len();
        assert_eq!(n, 2, "{:?}", a.hud.cmd.transcript());
        let (was, shape) = (hatch_settings(&a), boundary(&a));
        assert_eq!(was.scale, 1.0);
        a.scene.selected = vec![1];
        typed(&mut a, "HatchScale\n2\n");
        assert!(a.crv_tool.is_none(), "{:?}", a.hud.cmd.transcript());
        let now = hatch_settings(&a);
        assert_eq!(now.scale, 2.0);
        assert_eq!((now.pattern, now.rotation), (was.pattern, was.rotation));
        assert_eq!(boundary(&a), shape, "the boundary is untouched");
        typed(&mut a, "Undo\n");
        assert_eq!(hatch_settings(&a).scale, 1.0, "one Undo step");
        // The same scale again changes nothing.
        a.scene.selected = vec![1];
        typed(&mut a, "HatchScale\n1\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .last()
            .unwrap()
            .contains("nothing to change"));
    }

    #[test]
    fn hatch_scale_refuses_a_scale_at_or_below_zero_and_non_hatches() {
        if !narwhal_host_document::opennurbs_available() {
            return;
        }
        let mut a = app();
        typed(&mut a, "Polyline\nw0,0,0\nw4,0,0\nw4,4,0\nw0,4,0\nC\n");
        a.scene.selected = vec![0];
        typed(&mut a, "Hatch\n\n");
        a.scene.selected = vec![1];
        for bad in ["0", "-1"] {
            typed(&mut a, &format!("HatchScale\n{bad}\n"));
            let t = a.hud.cmd.transcript().join("\n");
            assert!(t.contains("the scale must be above zero"), "{t}");
            assert!(a.crv_tool.is_some(), "asks again");
            typed(&mut a, "\n");
            a.scene.selected = vec![1];
        }
        assert_eq!(hatch_settings(&a).scale, 1.0);
        a.scene.selected = vec![0];
        typed(&mut a, "HatchScale\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("HatchScale: select hatches"), "{t}");
    }
}
