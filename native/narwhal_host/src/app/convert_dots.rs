// SPDX-License-Identifier: GPL-3.0-or-later
//! ConvertDots (#1754): the selected text dots become points or text objects.
//!
//! Options typed on the line: `Output=Point|Text` (help MEASURED "Point"; OURS default Point; Points still typed) and
//! `DeleteInput=Yes|No` (OURS default No). A point is exactly at the dot's location; a text
//! object keeps the dot's string, at the dot's location, in the world XY plane and the
//! current dimension style. Each new object takes the dot's attributes (layer, colour,
//! name). Objects that are not text dots are left out and counted. ONE Undo step.
use super::mesh_extrude::{is_key, options, yes_no};
use super::{App, Changed};
use narwhal_host_document as hd;
use narwhal_host_document::annotation::AnnotationPlane;
use narwhal_host_document::display::{AnnotationKind, DisplayGeometry};

const NAME: &str = "ConvertDots";

impl App {
    /// The text dots among `ids`: id, location and string.
    fn dots_of(&self, ids: &[hd::Id]) -> Vec<(hd::Id, [f64; 3], String)> {
        let Some(a) = self.history.authority.as_ref() else {
            return Vec::new();
        };
        ids.iter()
            .filter_map(|&id| match a.doc.display(id).ok()? {
                DisplayGeometry::Annotation(d) if d.kind == AnnotationKind::TextDot => {
                    Some((id, *d.points.first()?, d.text))
                }
                _ => None,
            })
            .collect()
    }

    pub(super) fn convert_dots_command(&mut self, line: &str) -> Option<Changed> {
        let word = line.split_whitespace().next()?;
        if !word
            .trim_start_matches(['_', '-', '!'])
            .eq_ignore_ascii_case(NAME)
        {
            return None;
        }
        self.hud.cmd.set_last(NAME);
        let (mut text, mut delete) = (false, false);
        let mut bad = None;
        for (k, v) in options(line) {
            if is_key(&k, "Output") && (is_key(&v, "Point") || is_key(&v, "Points")) {
                text = false;
            } else if is_key(&k, "Output") && is_key(&v, "Text") {
                text = true;
            } else if let (true, Some(y)) = (is_key(&k, "DeleteInput"), yes_no(&v)) {
                delete = y;
            } else {
                bad = Some(format!("{k}={v}"));
            }
        }
        let result = match bad {
            Some(w) => Err(format!(
                "unknown option '{w}' (Output=Point|Text, DeleteInput=Yes|No)"
            )),
            None => self.convert_dots(text, delete),
        };
        let (msg, changed) = match result {
            Ok(m) => (m, true),
            Err(e) => (format!("{NAME}: {e}; nothing changed"), false),
        };
        self.hud.cmd.message(msg);
        self.sync();
        Some(Changed {
            redraw: true,
            upload: changed,
            geometry: changed,
        })
    }

    fn convert_dots(&mut self, text: bool, delete: bool) -> Result<String, String> {
        self.ensure_authority()?;
        let ids = self.selected_ids();
        let dots = self.dots_of(&ids);
        if dots.is_empty() {
            return Err("select text dots".into());
        }
        let others = ids.len() - dots.len();
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let mut sources = Vec::new();
        for (id, p, s) in &dots {
            let attributes = doc.object(*id).ok_or("no such object")?.attributes.clone();
            sources.push((*id, *p, s.clone(), attributes));
        }
        let made = self
            .history
            .authority
            .as_mut()
            .ok_or("no document")?
            .step(NAME, |t| {
                let mut made = Vec::new();
                for (id, p, s, attributes) in sources {
                    let new = if text {
                        let plane = AnnotationPlane {
                            origin: p,
                            x_axis: [1.0, 0.0, 0.0],
                            y_axis: [0.0, 1.0, 0.0],
                        };
                        t.add_text(&s, None, &plane)?
                    } else {
                        let o = t
                            .document()
                            .new_object(hd::build::point(p)?, attributes.layer)?;
                        t.add_object(o)?
                    };
                    let mut o = t.document().object(new).expect("just added").clone();
                    o.attributes = attributes;
                    t.replace_object(o)?;
                    if delete {
                        t.delete_object(id)?;
                    }
                    made.push(new.0);
                }
                Ok(made)
            })?;
        self.history.refresh(&mut self.scene.doc)?;
        let n = made.len();
        self.scene.keep_after_rebuild = made;
        let kind = if text { "text object" } else { "point" };
        let mut msg = format!("{NAME}: {n} text dot(s) converted to {kind}s");
        if delete {
            msg += "; the dots were deleted";
        }
        if others > 0 {
            msg += &format!("; {others} object(s) that are not text dots left out");
        }
        Ok(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::document::Geometry;

    fn add_dot(a: &mut App, p: [f64; 3], s: &str) {
        a.ensure_authority().unwrap();
        a.history
            .authority
            .as_mut()
            .unwrap()
            .step("dot", |t| t.add_text_dot(p, s))
            .unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
    }

    fn undo(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    #[test]
    fn a_dot_at_1_2_3_becomes_a_point_at_1_2_3_in_one_undo() {
        if !hd::opennurbs_available() {
            return;
        }
        let mut a = app();
        add_dot(&mut a, [1.0, 2.0, 3.0], "A");
        a.scene.selected = vec![0];
        let steps = undo(&a);
        typed(&mut a, "ConvertDots Output=Point DeleteInput=Yes\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("1 text dot(s) converted to points"), "{t}");
        assert_eq!(undo(&a), steps + 1);
        assert_eq!(a.scene.doc.objects.len(), 1, "the dot was deleted");
        assert_eq!(
            a.scene.doc.objects[0].geometry,
            Geometry::Point([1.0, 2.0, 3.0])
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert!(!matches!(
            a.scene.doc.objects[0].geometry,
            Geometry::Point(_)
        ));
    }

    #[test]
    fn output_text_keeps_the_string_and_no_dots_is_refused() {
        if !hd::opennurbs_available() {
            return;
        }
        let mut a = app();
        add_dot(&mut a, [1.0, 2.0, 3.0], "Hello");
        a.scene.selected = vec![0];
        typed(&mut a, "ConvertDots Output=Text\n");
        let d = &a.history.authority.as_ref().unwrap().doc;
        assert_eq!(d.object_ids().len(), 2, "the dot stays");
        let id = d.object_ids()[1];
        let info = d.annotation_info(id).unwrap();
        assert_eq!(info.text, "Hello");
        assert_eq!(info.plane.origin, [1.0, 2.0, 3.0]);
        typed(&mut a, "Point\n5,5,0\n");
        let k = a.scene.doc.objects.len() as u32 - 1;
        a.scene.selected = vec![k];
        let steps = undo(&a);
        typed(&mut a, "ConvertDots\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("select text dots; nothing changed"), "{t}");
        // Help MEASURED: the output choice is named "Point", not "Points".
        typed(&mut a, "ConvertDots Output=Mesh\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("(Output=Point|Text, DeleteInput=Yes|No)"), "{t}");
        assert_eq!(undo(&a), steps);
    }
}
