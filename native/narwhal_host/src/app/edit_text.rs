// SPDX-License-Identifier: GPL-3.0-or-later
//! EditText: change the text of an existing text, leader or dimension.
//!
//! MEASURED (help: Text, Dimensions) an annotation's text is edited after creation from
//! its edit dialog, opened by double-clicking it. Here the edit is a command-line prompt
//! showing the current text as the default: Enter keeps it, Esc cancels, a typed line
//! replaces it (in a dimension "<>" stands for the measurement). ONE Undo step; the
//! object stays selected. A double-click on one annotation starts it (OURS: the dialog
//! is the command line).
use super::{App, Changed};
use narwhal_host_document::annotation::AnnotationKind;
use narwhal_host_document::Id;

impl App {
    /// The prompt for EditText on the selection, or why it cannot run.
    pub(super) fn edit_text_prompt(&self, ids: &[Id]) -> Result<String, String> {
        let a = self.history.authority.as_ref().ok_or("no document")?;
        let [id] = ids[..] else {
            return Err("select one text, leader or dimension".into());
        };
        match a.doc.annotation_info(id) {
            Ok(i) if i.kind != AnnotationKind::Hatch => Ok(format!("New text <{}>:", i.text)),
            _ => Err("the selected object is not a text, leader or dimension; not changed".into()),
        }
    }

    /// The typed answer to EditText's prompt: empty keeps the text.
    pub(super) fn edit_text_answer(&mut self, line: &str) -> Changed {
        let ids = self.selected_ids();
        let text = line.trim_end_matches(['\r', '\n']);
        let done = match (self.history.authority.as_mut(), &ids[..]) {
            (None, _) => Err("no document".to_string()),
            (Some(_), _) if text.trim().is_empty() => Ok("EditText: text unchanged".to_string()),
            (Some(a), [id]) => a
                .step("EditText", |tx| tx.set_annotation_text(*id, text))
                .map(|()| format!("Text changed to {text:?}")),
            (Some(_), _) => Err("select one text, leader or dimension".to_string()),
        };
        let mut c = self.keep_selection_after_edit(done.map_err(|e| format!("EditText: {e}")));
        c.geometry = true;
        c
    }

    /// A double-click that picked exactly one annotation starts EditText on it.
    pub(super) fn edit_text_on_double_click(&mut self) -> Option<Changed> {
        let ids = self.selected_ids();
        let prompt = self.edit_text_prompt(&ids).ok()?;
        self.hud.cmd.set_last("EditText");
        self.prop_prompt = Some("EditText");
        self.sync();
        self.hud.cmd.message(prompt);
        Some(Changed {
            redraw: true,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use super::*;

    fn newest(a: &App) -> Id {
        *a.history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .object_ids()
            .last()
            .unwrap()
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    fn text(a: &App, id: Id) -> String {
        super::super::annot::info(a, id).text
    }

    /// EditText on a selected text: the current text is the default, a typed line
    /// replaces it as ONE Undo step and the text stays selected; Enter and Esc keep it.
    #[test]
    fn edit_text_replaces_the_text() {
        let mut a = app();
        typed(&mut a, "Text\n2,3,0\nHello\n");
        let id = newest(&a);
        typed(&mut a, "SelAll\n");
        let n = undos(&a);
        typed(&mut a, "EditText\n");
        assert_eq!(last(&a), "New text <Hello>:");
        typed(&mut a, "\n");
        assert_eq!(text(&a, id), "Hello");
        assert_eq!(undos(&a), n, "Enter keeps the text, no Undo step");
        typed(&mut a, "EditText\n");
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert!(a.prop_prompt.is_none());
        assert_eq!(undos(&a), n);
        typed(&mut a, "EditText\nWorld two\n");
        assert_eq!(text(&a, id), "World two", "{}", last(&a));
        assert_eq!(undos(&a), n + 1);
        assert_eq!(a.scene.selected, vec![0], "still selected");
    }

    /// A dimension's text keeps "<>" as its measurement; a curve is refused by name.
    #[test]
    fn edit_text_dimension_and_refusal() {
        let mut a = app();
        typed(&mut a, "DimAligned\n0,0,0\n3,4,0\n0,5,0\n");
        let id = newest(&a);
        typed(&mut a, "SelAll\nEditText\n");
        assert_eq!(last(&a), "New text <<>>:");
        typed(&mut a, "<> TYP\n");
        assert_eq!(text(&a, id), "<> TYP");
        typed(&mut a, "SelNone\nLine\n0,0,0\n1,1,0\n");
        let line_id = newest(&a);
        let k = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| o.id == line_id.0)
            .unwrap();
        a.scene.selected = vec![k as u32];
        let n = undos(&a);
        typed(&mut a, "EditText\n");
        assert!(
            last(&a).contains("not a text, leader or dimension"),
            "{}",
            last(&a)
        );
        assert!(a.prop_prompt.is_none());
        assert_eq!(undos(&a), n);
    }

    /// A double-click on a text opens the edit; on a curve it does nothing.
    #[test]
    fn double_click_on_text_starts_edit_text() {
        let mut a = app();
        typed(&mut a, "Text\n2,3,0\nHello\nSelAll\n");
        assert!(a.edit_text_on_double_click().is_some());
        assert_eq!(last(&a), "New text <Hello>:");
        typed(&mut a, "Bye\n");
        assert_eq!(text(&a, newest(&a)), "Bye");
        typed(&mut a, "SelNone\nLine\n0,0,0\n1,1,0\nSelAll\n");
        assert!(a.edit_text_on_double_click().is_none(), "two objects");
    }

    /// Two quick clicks on a leader's line in a viewport open its edit; one click only
    /// selects it.
    #[test]
    fn viewport_double_click_edits_a_leader() {
        let mut a = app();
        typed(&mut a, "Leader\n0,0,0\n3,3,0\n\nNote\n");
        a.scene.selected.clear();
        a.sync();
        let (x, y) = crate::snap::project(a.scene.camera(), [1.5, 1.5, 0.0]).unwrap();
        a.cursor(x, y);
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert_eq!(a.scene.selected.len(), 1, "picked");
        assert!(a.prop_prompt.is_none(), "one click only selects");
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert_eq!(a.prop_prompt, Some("EditText"), "{}", last(&a));
        assert_eq!(last(&a), "New text <Note>:");
        typed(&mut a, "Edited\n");
        assert_eq!(text(&a, newest(&a)), "Edited");
    }
}
