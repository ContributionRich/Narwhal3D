//! SPDX-License-Identifier: GPL-3.0-or-later
//! ScaleTextHeight (#1226): scale the text height of the picked texts, leaders and
//! dimensions by a typed factor.
//!
//! MEASURED (help): select text objects, then enter a scale factor; the relative sizes
//! between them are kept and the space between them is not scaled. Each annotation's
//! plane (its anchor), points and text stay. MEASURED (help): the command "changes the
//! Model space scale value in text properties" -- so the text height property stays and
//! the annotation's model space scale (openNURBS DimScale, host_document
//! `set_model_scale`) is multiplied; the drawn text and arrowheads are their sizes times
//! it. One Undo step for every object changed; a run that changes nothing records none.
//!
//! OURS: objects that are not texts, leaders or dimensions among the picks are left out
//! and counted; the wording.
use super::*;
use narwhal_host_document::annotation::AnnotationKind;

impl App {
    /// The texts, leaders and dimensions among `ids`, with their model space scales.
    fn texts_of(&self, ids: &[hd::Id]) -> Vec<(hd::Id, f64)> {
        let Some(a) = self.history.authority.as_ref() else {
            return Vec::new();
        };
        ids.iter()
            .filter_map(|&id| {
                let info = a.doc.annotation_info(id).ok()?;
                (info.kind != AnnotationKind::Hatch).then_some((id, info.model_scale))
            })
            .collect()
    }

    /// The object step answered.
    pub(super) fn scale_text_height_objects(&mut self, ids: Vec<hd::Id>) -> Changed {
        self.scene.selected.clear();
        let found: Vec<hd::Id> = self.texts_of(&ids).into_iter().map(|t| t.0).collect();
        if found.is_empty() {
            return self.curve_tool_say("ScaleTextHeight: select text objects".into(), false);
        }
        let others = ids.len() - found.len();
        if others > 0 {
            self.hud.cmd.message(format!(
                "ScaleTextHeight: {others} object(s) that are not text left out"
            ));
        }
        self.crv_tool.as_mut().expect("running").set = found;
        self.ask_curve_tool();
        quiet()
    }

    /// A typed scale factor.
    pub(super) fn scale_text_height_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.curve_tool_cancel();
        }
        let Ok(factor) = text.parse::<f64>() else {
            return self.curve_tool_say(format!("Unknown answer \"{text}\""), false);
        };
        if !(factor.is_finite() && factor > 0.0) {
            return self.curve_tool_say(
                "ScaleTextHeight: the factor must be above zero".into(),
                false,
            );
        }
        if factor == 1.0 {
            return self.curve_tool_end("ScaleTextHeight: nothing to change".into(), false);
        }
        let ids = self.crv_tool.as_ref().expect("running").set.clone();
        let edits = self.texts_of(&ids);
        let a = self.history.authority.as_mut().expect("authority");
        let mut t = a.doc.begin("ScaleTextHeight");
        for (id, s) in &edits {
            if let Err(e) = t.set_model_scale(*id, s * factor) {
                t.cancel();
                return self.curve_tool_end(format!("ScaleTextHeight: {}", e.message()), false);
            }
        }
        t.commit();
        if let Err(e) = self.history.refresh_all(&mut self.scene.doc) {
            return self.curve_tool_end(format!("ScaleTextHeight: {e}"), false);
        }
        self.scene.rebuild();
        let n = edits.len();
        self.curve_tool_end(format!("ScaleTextHeight: {n} object(s) changed"), true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    use narwhal_host_document::annotation::AnnotationInfo;

    fn infos(a: &App) -> Vec<AnnotationInfo> {
        let d = &a.history.authority.as_ref().unwrap().doc;
        d.objects()
            .filter_map(|o| d.annotation_info(o.id).ok())
            .collect()
    }
    /// The drawn text's extent across its strokes (the Text, object `k`).
    fn drawn_height(a: &App, k: usize) -> f64 {
        let Geometry::Annotation { strokes, .. } = &a.scene.doc.objects[k].geometry else {
            panic!("not an annotation")
        };
        let ys: Vec<f64> = strokes.iter().flatten().map(|p| p[1]).collect();
        assert!(!ys.is_empty());
        ys.iter().cloned().fold(f64::MIN, f64::max) - ys.iter().cloned().fold(f64::MAX, f64::min)
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// Factor 2 doubles the model space scale of a text, a leader and a dimension (the
    /// text height property stays, as the help says); anchors, points and text stay; a line among the picks is counted and left out; one Undo restores all.
    #[test]
    fn scale_text_height_doubles_keeps_anchors_and_is_one_undo() {
        if !narwhal_host_document::opennurbs_available() {
            return;
        }
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        typed(&mut a, "Text\nHeight=1.5\n2,3,0\nAbc\n");
        typed(&mut a, "Leader\n0,0,0\n3,3,0\n5,3,0\n\nNote\n");
        typed(&mut a, "Dim\n0,0,0\n4,0,0\n2,-2,0\n");
        let was = infos(&a);
        assert_eq!(was.len(), 3, "{:?}", a.hud.cmd.transcript());
        let n = undos(&a);
        let drawn = drawn_height(&a, 1);
        typed(&mut a, "SelAll\nScaleTextHeight\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains("ScaleTextHeight: 1 object(s) that are not text left out"),
            "{t}"
        );
        typed(&mut a, "2\n");
        assert!(a.crv_tool.is_none(), "{:?}", a.hud.cmd.transcript());
        assert_eq!(undos(&a), n + 1, "one Undo step");
        let now = infos(&a);
        for (w, b) in was.iter().zip(&now) {
            assert!(
                (b.model_scale - 2.0 * w.model_scale).abs() < 1e-12,
                "{w:?} -> {b:?}"
            );
            assert_eq!(
                b.text_height, w.text_height,
                "the text height property stays"
            );
            assert_eq!(b.plane, w.plane, "the anchor stays");
            assert_eq!(b.points, w.points);
            assert_eq!(b.text, w.text);
        }
        assert_eq!(now[0].text_height, 1.5);
        assert_eq!(now[0].model_scale, 2.0);
        // The display draws the text at height times model space scale.
        assert!((drawn_height(&a, 1) - 2.0 * drawn).abs() < 1e-9);
        // Twice more: the scales compose (2 x 3).
        typed(&mut a, "SelAll\nScaleTextHeight\n3\n");
        assert_eq!(infos(&a)[0].model_scale, 6.0);
        typed(&mut a, "Undo\nUndo\n");
        let back = infos(&a);
        for (w, b) in was.iter().zip(&back) {
            assert_eq!(b.model_scale, w.model_scale, "Undo restores");
            assert_eq!(w.model_scale, 1.0);
        }
    }

    /// A factor at or below zero is refused and asked again; 1 changes nothing and records
    /// no Undo step; a selection with no text is refused.
    #[test]
    fn scale_text_height_refuses_bad_factors_and_non_text() {
        if !narwhal_host_document::opennurbs_available() {
            return;
        }
        let mut a = app();
        typed(&mut a, "Text\n0,0,0\nAb\n");
        let n = undos(&a);
        for bad in ["0", "-2"] {
            typed(&mut a, &format!("SelAll\nScaleTextHeight\n{bad}\n"));
            let t = a.hud.cmd.transcript().join("\n");
            assert!(t.contains("the factor must be above zero"), "{t}");
            assert!(a.crv_tool.is_some(), "asks again");
            typed(&mut a, "\n");
        }
        typed(&mut a, "SelAll\nScaleTextHeight\n1\n");
        assert_eq!(undos(&a), n, "nothing changed: no Undo step");
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        let k = a.scene.doc.objects.len() as u32 - 1;
        a.scene.selected = vec![k];
        typed(&mut a, "ScaleTextHeight\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("ScaleTextHeight: select text objects"), "{t}");
    }
}
