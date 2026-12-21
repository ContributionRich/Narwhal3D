// SPDX-License-Identifier: GPL-3.0-or-later
//! No silent data loss: New, Open, Close and Exit replace or end the document only once
//! its unsaved changes are saved or knowingly discarded.
//!
//! "Unsaved" is the authoritative document's dirty flag, which follows the Undo history
//! (Undo back to the saved point is clean; narwhal_host_document `is_modified`).
//! A dirty document asks "Save changes to <name>? (Yes/No/Cancel)" on the command line
//! (OURS: the wording; a typed path answers Yes and saves there). Cancel, Esc, or a save
//! that fails VETOES the action: the window stays open and the document stays. When the
//! document changed while the question was waiting (an AI edit), No asks again: the
//! answer was given about older content.
use super::docstate::DocPrompt;
use super::{App, Changed};

/// What waits on the answer.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Replace {
    /// Open a file (None: ask with the dialog, or say how to type one).
    Open(Option<std::path::PathBuf>),
    /// A new empty document.
    New,
    /// Close the window (Close and Exit: the native host holds one document).
    Exit,
}

impl Replace {
    fn title(&self) -> &'static str {
        match self {
            Replace::Open(_) => "Open",
            Replace::New => "New",
            Replace::Exit => "Exit",
        }
    }
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// Unsaved changes in the document of record?
    pub fn is_dirty(&self) -> bool {
        self.history
            .authority
            .as_ref()
            .is_some_and(|a| a.doc.is_modified())
    }

    /// The window may close: Exit (or the close button) was allowed.
    pub fn exit_approved(&self) -> bool {
        self.exit_approved
    }

    /// The window's close button / Exit / Close: closes now when nothing is unsaved,
    /// otherwise asks first. The window exits only once [`App::exit_approved`].
    pub fn request_exit(&mut self) -> Changed {
        let msg = self.guard(Replace::Exit);
        self.report(msg)
    }

    fn report(&mut self, msg: Result<String, String>) -> Changed {
        match msg {
            Ok(m) | Err(m) if !m.is_empty() => self.hud.cmd.message(m),
            _ => {}
        }
        self.sync();
        Changed {
            redraw: true,
            geometry: true,
            upload: true,
        }
    }

    /// Runs `action` now, or asks about the unsaved changes first (an empty message).
    pub(super) fn guard(&mut self, action: Replace) -> Result<String, String> {
        // A running background Save first finishes: whether anything is unsaved is then
        // known (today's Exit/New/Open drain `save_queue` first).
        self.drain_save();
        if !self.is_dirty() {
            return self.replace_now(action);
        }
        let state = self.edit_state();
        self.doc_prompt = Some(DocPrompt::Unsaved { action, state });
        self.ask_unsaved();
        Ok(String::new())
    }

    fn edit_state(&self) -> u64 {
        self.history
            .authority
            .as_ref()
            .map_or(0, |a| a.doc.edit_state())
    }

    pub(super) fn unsaved_question(&self) -> String {
        let name = self
            .history
            .authority
            .as_ref()
            .and_then(|a| a.doc.path())
            .and_then(|p| p.file_name())
            .map_or_else(|| "Untitled".to_string(), |n| n.to_string_lossy().into());
        format!("Save changes to {name}? (Yes/No/Cancel)")
    }

    fn ask_unsaved(&mut self) {
        let q = self.unsaved_question();
        self.sync();
        self.hud.cmd.message(q.clone());
        // With the window the question is a modal dialog (Y / N / Esc answer it there).
        if self.hud.chrome.is_some() {
            let heading = q.trim_end_matches(" (Yes/No/Cancel)");
            self.open_dialog(
                narwhal_host_chrome::Dialog::question(
                    heading,
                    "Your changes are lost if you don't save them.",
                ),
                super::dialogs::Purpose::Unsaved,
            );
        }
    }

    fn replace_now(&mut self, action: Replace) -> Result<String, String> {
        match action {
            Replace::Exit => {
                self.exit_approved = true;
                Ok(String::new())
            }
            Replace::New => self.new_document(),
            Replace::Open(mut path) => {
                if path.is_none() && self.dialogs {
                    let req = self.command_request("open").expect("Open asks");
                    match self.choose_full(req) {
                        super::Chosen::Path(p) => path = Some(p),
                        super::Chosen::Cancelled => return Ok("Open cancelled".into()),
                        super::Chosen::Unavailable => return Ok(super::typed_hint("Open")),
                    }
                }
                self.open_any(path)
            }
        }
    }

    fn new_document(&mut self) -> Result<String, String> {
        let a = crate::authority::Authority::new().map_err(|e| format!("New: {e}"))?;
        self.scene.doc = crate::authority::display_cache(&a.doc)?;
        self.scene.selected.clear();
        self.history = crate::edit::History::with_authority(a);
        self.generation += 1;
        Ok("New document".into())
    }

    /// The typed answer: Yes (save, then go on), No (discard, then go on), Cancel/empty
    /// (veto), or a path (save there, then go on).
    pub(super) fn unsaved_input(&mut self, action: Replace, state: u64, line: &str) -> Changed {
        let word = line.trim().to_ascii_lowercase();
        let title = action.title();
        match word.as_str() {
            "" | "c" | "cancel" => {
                self.hud.cmd.message(format!("{title} cancelled"));
                self.sync();
                quiet()
            }
            "n" | "no" | "dontsave" | "don't save" => {
                if self.edit_state() != state {
                    // Changed since the question: the answer was about older content.
                    self.hud
                        .cmd
                        .message("The document changed while waiting; asking again");
                    self.doc_prompt = Some(DocPrompt::Unsaved {
                        state: self.edit_state(),
                        action,
                    });
                    self.ask_unsaved();
                    return quiet();
                }
                let done = self.replace_now(action);
                self.report(done)
            }
            _ => {
                let typed = (!matches!(word.as_str(), "y" | "yes" | "save"))
                    .then(|| std::path::PathBuf::from(line.trim().trim_matches('"')));
                let untitled = self
                    .history
                    .authority
                    .as_ref()
                    .is_none_or(|a| a.doc.path().is_none());
                let mut path = typed;
                if path.is_none() && untitled && self.dialogs {
                    path = self.choose(self.save_request("Save"));
                    if path.is_none() {
                        self.hud.cmd.message(format!("{title} cancelled"));
                        self.sync();
                        return quiet();
                    }
                }
                if path.is_none() && untitled {
                    // Ask again: a path is needed (the dialog is not available here).
                    self.doc_prompt = Some(DocPrompt::Unsaved { action, state });
                    self.sync();
                    self.hud
                        .cmd
                        .message("Untitled: type the path to save to (or No / Cancel)".to_string());
                    return quiet();
                }
                match self.save_file(path, false) {
                    Err(e) => {
                        self.hud.cmd.message(format!("{e}; {title} cancelled"));
                        self.sync();
                        quiet()
                    }
                    // file_commands._settle_unsaved: a `.3dm` answer writes the
                    // interchange copy and then goes on, exactly as today's app.
                    Ok(saved) if self.is_dirty() && !saved.starts_with("Exported ") => {
                        // Something the save did not capture: never discard it silently.
                        self.hud.cmd.message(saved);
                        self.doc_prompt = Some(DocPrompt::Unsaved {
                            state: self.edit_state(),
                            action,
                        });
                        self.ask_unsaved();
                        quiet()
                    }
                    Ok(saved) => {
                        self.hud.cmd.message(saved);
                        let done = self.replace_now(action);
                        self.report(done)
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use super::*;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("nw-unsaved-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn dirty_app() -> App {
        let mut a = app();
        assert!(!a.is_dirty(), "the startup document is clean");
        typed(&mut a, "Line\n0,0,0\n3,4,0\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert!(a.is_dirty());
        a
    }

    /// P-H3: a chooser Cancel and "no chooser at all" say different things, and
    /// neither changes the document (Python filedialog CANCEL vs UNAVAILABLE).
    #[test]
    fn chooser_cancel_and_unavailable_are_told_apart() {
        use super::super::Chosen;
        let mut a = dirty_app();
        a.dialogs = true;
        a.file_chooser = |_, _, _, _| Chosen::Cancelled;
        for (cmd, want) in [
            ("SaveAs", "SaveAs cancelled"),
            ("Import", "Import cancelled"),
            ("Export", "Export cancelled"),
        ] {
            typed(&mut a, &format!("{cmd}\n"));
            assert_eq!(last(&a), want);
        }
        assert!(
            a.is_dirty() && a.scene.doc.objects.len() == 1,
            "nothing changed"
        );
        a.file_chooser = |_, _, _, _| Chosen::Unavailable;
        typed(&mut a, "SaveAs\n");
        let t = last(&a);
        assert!(
            t.starts_with("No file dialog is available") && t.contains("SaveAs <path>"),
            "{t}"
        );
        typed(&mut a, "Import\n");
        assert!(last(&a).contains("Import <path>"), "{}", last(&a));
        assert!(
            a.is_dirty() && a.scene.doc.objects.len() == 1,
            "nothing changed"
        );
        // The chooser gets Python's title and the document's folder.
        a.file_chooser = |save, title, start, filters| {
            // The filters are the Save As chooser's (file_dialogs::save_filters, RT-07).
            let first = &super::super::file_dialogs::save_filters()[0].1;
            assert!(save && title == "Save As" && filters[0].1 == first.as_slice());
            // A folder, or a suggested file in one (`choose_file`'s `start`).
            assert!(
                start.is_dir() || start.parent().is_some_and(|d| d.is_dir()),
                "{start:?}"
            );
            Chosen::Cancelled
        };
        typed(&mut a, "SaveAs\n");
    }

    #[test]
    fn exit_with_unsaved_changes_asks_and_cancel_vetoes() {
        let mut a = app();
        typed(&mut a, "Exit\n");
        assert!(a.exit_approved(), "nothing unsaved: Exit closes at once");

        let mut a = dirty_app();
        typed(&mut a, "Exit\n");
        assert!(!a.exit_approved());
        assert_eq!(last(&a), "Save changes to Untitled? (Yes/No/Cancel)");
        typed(&mut a, "Cancel\n");
        assert!(!a.exit_approved() && a.is_dirty());
        assert_eq!(last(&a), "Exit cancelled");
        // The close button, then Esc: vetoed too.
        a.request_exit();
        assert!(!a.exit_approved());
        typed(&mut a, "\u{1b}");
        assert!(!a.exit_approved());
        assert_eq!(a.scene.doc.objects.len(), 1);
        // Undo back to the saved point is clean: Close needs no question.
        typed(&mut a, "Undo\n");
        assert!(!a.is_dirty());
        typed(&mut a, "Close\n");
        assert!(a.exit_approved());
    }

    #[test]
    fn no_discards_and_yes_saves_before_going_on() {
        let mut a = dirty_app();
        a.request_exit();
        typed(&mut a, "No\n");
        assert!(a.exit_approved());

        // Untitled: Yes needs a path; a failed save vetoes and keeps the work.
        let d = scratch("yes");
        let mut a = dirty_app();
        typed(&mut a, "Exit\n");
        typed(&mut a, "Yes\n");
        assert!(!a.exit_approved());
        assert!(
            last(&a).starts_with("Untitled: type the path"),
            "{}",
            last(&a)
        );
        let bad = d.join("missing-folder").join("x.3dm");
        typed(&mut a, &format!("{}\n", bad.display()));
        assert!(last(&a).starts_with("Save:"), "{}", last(&a));
        assert!(last(&a).ends_with("Exit cancelled"), "{}", last(&a));
        assert!(!a.exit_approved() && a.is_dirty() && !bad.exists());
        // Saved: then it exits.
        let good = d.join("kept.narwhal");
        typed(&mut a, "Exit\n");
        typed(&mut a, &format!("{}\n", good.display()));
        assert!(a.exit_approved() && !a.is_dirty());
        let saved = narwhal_host_document::Document::open_narwhal(&good).unwrap();
        assert_eq!(saved.object_ids().len(), 1);
        // A .3dm answer (file_commands._settle_unsaved -> write_document): today's app
        // writes the interchange copy and goes on.
        let copy = d.join("copy.3dm");
        let mut b = dirty_app();
        typed(&mut b, "Exit\n");
        typed(&mut b, &format!("{}\n", copy.display()));
        assert!(last(&b).starts_with("Exported 1 object(s)"), "{}", last(&b));
        assert!(b.exit_approved());
        assert_eq!(
            narwhal_host_document::Document::open_3dm(&copy)
                .unwrap()
                .object_ids()
                .len(),
            1
        );
        // An opened project: Yes saves in place without asking for a path.
        let mut a = app();
        typed(&mut a, &format!("Open {}\n", good.display()));
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        typed(&mut a, "New\n");
        assert_eq!(last(&a), "Save changes to kept.narwhal? (Yes/No/Cancel)");
        typed(&mut a, "y\n");
        assert_eq!(last(&a), "New document");
        assert!(a.scene.doc.objects.is_empty() && !a.is_dirty());
        let saved = narwhal_host_document::Document::open_narwhal(&good).unwrap();
        assert_eq!(saved.object_ids().len(), 2);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn open_does_not_replace_unsaved_work_without_an_answer() {
        let d = scratch("open");
        let other = d.join("other.3dm");
        let mut a = app();
        typed(&mut a, "Point\n5,5,0\n");
        typed(&mut a, &format!("Save {}\n", other.display()));
        let mut a = dirty_app();
        typed(&mut a, &format!("Open {}\n", other.display()));
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert!(matches!(
            a.scene.doc.objects[0].geometry,
            crate::document::Geometry::Curve(_)
        ));
        typed(&mut a, "Cancel\n");
        assert_eq!(last(&a), "Open cancelled");
        assert!(a.is_dirty());
        typed(&mut a, &format!("Open {}\n", other.display()));
        typed(&mut a, "No\n");
        assert!(last(&a).starts_with("Opened"), "{}", last(&a));
        assert!(matches!(
            a.scene.doc.objects[0].geometry,
            crate::document::Geometry::Point(_)
        ));
        assert!(!a.is_dirty());
        std::fs::remove_dir_all(&d).ok();
    }

    /// An edit made while the question waits (an AI edit): No asks again.
    #[test]
    fn an_edit_while_asking_is_not_discarded_by_an_earlier_answer() {
        let mut a = dirty_app();
        typed(&mut a, "Exit\n");
        let made = a.history.add(
            &mut a.scene.doc,
            crate::document::Geometry::Point([1.0, 2.0, 3.0]),
        );
        assert!(made.is_ok());
        typed(&mut a, "No\n");
        assert!(!a.exit_approved());
        assert_eq!(last(&a), "Save changes to Untitled? (Yes/No/Cancel)");
        typed(&mut a, "No\n");
        assert!(a.exit_approved());
    }
}
