// SPDX-License-Identifier: GPL-3.0-or-later
//! No silent data loss: New, Open, Close and Exit replace or end the document only once
//! its unsaved changes are saved or knowingly discarded.
//!
//! "Unsaved" is the authoritative document's dirty flag, which follows the Undo history
//! (Undo back to the saved point is clean; narwhal_host_document `is_modified`). The
//! question, its answers and the save it may need are decided by ONE
//! `narwhal_host_doc_guard::Guard` per document (fail-closed: only `Proceed` replaces or
//! ends the document). MEASURED (file_commands.py `_SAVE_QUESTION`, via the guard's
//! `Prompt`): "Save changes to <name>?", "Your changes will be lost if you don't save
//! them.", Save / Don't Save / Cancel. On the command line the question reads
//! "... (Yes/No/Cancel)" (OURS) and a typed path answers Yes and saves there. Cancel, Esc,
//! or a save that fails VETOES the action: the window stays open and the document stays.
//! When the document changed while the question was waiting (an AI edit), the answer
//! was about older content, so it asks again.
use super::docstate::DocPrompt;
use super::{App, Changed};
use narwhal_host_doc_guard as dg;

/// What waits on the answer.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Replace {
    /// Open a file (None: ask with the dialog, or say how to type one).
    Open(Option<std::path::PathBuf>),
    /// A new empty document.
    New,
    /// A new document from this template file (#100, `templates`).
    Template(std::path::PathBuf),
    /// Close the window (the native host holds one document, so Close ends it too).
    Close,
    /// Exit the application.
    Exit,
}

impl Replace {
    fn title(&self) -> &'static str {
        match self {
            Replace::Open(_) => "Open",
            Replace::New | Replace::Template(_) => "New",
            Replace::Close => "Close",
            Replace::Exit => "Exit",
        }
    }

    /// New and Open show their help line again when the answered question runs them.
    fn shows_help(&self) -> bool {
        matches!(self, Replace::New | Replace::Template(_) | Replace::Open(_))
    }

    fn action(&self) -> dg::Action {
        match self {
            Replace::Open(_) => dg::Action::Open,
            Replace::New | Replace::Template(_) => dg::Action::New,
            Replace::Close => dg::Action::Close,
            Replace::Exit => dg::Action::Exit,
        }
    }
}

/// The guard of the document on show, and what of that document it has been told.
#[derive(Debug, Default)]
pub(super) struct DocGuard {
    guard: dg::Guard,
    /// (document generation, edit state) last reported to `guard`.
    seen: Option<(u64, u64)>,
}

/// OURS since templates are there (#100): what plain New starts from, and how to use one.
pub(super) const NEW_DONE: &str = "New model (Untitled) with the internal defaults. \
To start from a template, type \"New <template>\".";
/// MEASURED file_commands.py request_exit (the window's Save question is up).
const EXIT_PREPARING: &str = "Preparing to exit -- Esc cancels Exit without interrupting Save";
/// MEASURED file_commands.py cancel_exit.
const EXIT_CANCELLED: &str = "Exit cancelled; any Save in progress continues";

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

    /// Tells the guard about every committed change since it last looked: a new
    /// document (Open / New / recovery) starts a fresh guard; a changed edit state
    /// (an edit, Undo or Redo) is an edit. A dirty document the guard thinks saved is
    /// an edit too (fail-closed: never discard on the guard's word alone).
    fn track_edits(&mut self) {
        let now = (self.generation, self.edit_state());
        let g = &mut self.doc_guard;
        match g.seen {
            Some((gen, _)) if gen != now.0 => {
                *g = DocGuard::default();
                g.seen = Some(now);
            }
            Some((_, state)) if state != now.1 => {
                // Exhausted counters stay dirty (the guard never wraps to clean).
                let _ = g.guard.edited();
                g.seen = Some(now);
            }
            None => g.seen = Some(now),
            _ => {}
        }
        let dirty = self.is_dirty();
        let g = &mut self.doc_guard;
        if dirty && !g.guard.is_dirty() {
            let _ = g.guard.edited();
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
        self.track_edits();
        if !matches!(self.doc_prompt, Some(DocPrompt::Unsaved { .. })) {
            // No question is on show: an abandoned earlier request approves nothing.
            self.doc_guard.guard.cancel();
        }
        let title = self.doc_title();
        match self.doc_guard.guard.request(action.action(), &title) {
            Ok(dg::Effect::Proceed(_)) => self.replace_now(action),
            Ok(dg::Effect::Prompt(p)) => {
                let asked = action.clone();
                self.doc_prompt = Some(DocPrompt::Unsaved { action });
                self.ask_unsaved(&asked, &p);
                Ok(String::new())
            }
            Ok(other) => {
                // WaitForSave / Veto / None never authorize: refuse by name.
                self.doc_guard.guard.cancel();
                Err(format!("{}: not now ({other:?})", action.title()))
            }
            Err(e) => Err(format!("{}: not now ({e:?})", action.title())),
        }
    }

    fn edit_state(&self) -> u64 {
        self.history
            .authority
            .as_ref()
            .map_or(0, |a| a.doc.edit_state())
    }

    fn doc_title(&self) -> String {
        self.history
            .authority
            .as_ref()
            .and_then(|a| a.doc.path())
            .and_then(|p| p.file_name())
            .map_or_else(|| "Untitled".to_string(), |n| n.to_string_lossy().into())
    }

    pub(super) fn unsaved_question(&self) -> String {
        let p = dg::Prompt::for_document(&self.doc_title());
        format!("{} (Yes/No/Cancel)", p.text)
    }

    fn ask_unsaved(&mut self, action: &Replace, p: &dg::Prompt) {
        self.sync();
        // With the window the question is a modal dialog (Y / N / Esc answer it there).
        // MEASURED file_commands.py `_settle_unsaved`: while today's in-app question is
        // up, New and Open end with "<verb>: answer the Save changes question" on the
        // command line. Without a dialog the line itself asks (OURS).
        let dialog = self.hud.chrome.is_some();
        if dialog && action.shows_help() {
            self.hud.cmd.message(format!(
                "{}: answer the Save changes question",
                action.title()
            ));
        } else if dialog && *action == Replace::Exit {
            // MEASURED file_commands.py request_exit.
            self.hud.cmd.message(EXIT_PREPARING);
        } else {
            self.hud.cmd.message(format!("{} (Yes/No/Cancel)", p.text));
        }
        if dialog {
            self.open_dialog(
                narwhal_host_chrome::Dialog::question_labeled(
                    &p.text,
                    p.detail,
                    p.buttons[0],
                    p.buttons[1],
                ),
                super::dialogs::Purpose::Unsaved,
            );
        }
    }

    fn replace_now(&mut self, action: Replace) -> Result<String, String> {
        match action {
            Replace::Close | Replace::Exit => {
                self.exit_approved = true;
                Ok(String::new())
            }
            Replace::New => self.new_document(),
            Replace::Template(path) => self.new_from_template(path),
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
        let shown = crate::authority::display_cache(&a.doc)?;
        self.history = crate::edit::History::with_authority(a);
        // The whole display (wires, shaded faces, exact cache, selection) is rebuilt with
        // the document: a bare `scene.doc =` left the old shaded owners indexing the new,
        // empty colour list (render.rs set_scene panic after New -> No).
        self.scene.replace_document(shown);
        self.generation += 1;
        Ok(NEW_DONE.into())
    }

    /// An ordinary Save / SaveAs through the guard: only the content the save captured
    /// counts as saved (a failed save leaves the document unsaved).
    pub(super) fn guarded_save(
        &mut self,
        path: Option<std::path::PathBuf>,
        save_as: bool,
    ) -> Result<String, String> {
        self.track_edits();
        let ticket = self.doc_guard.guard.begin_save().ok();
        let done = self.save_file(path, save_as);
        if let Some(t) = ticket {
            let result = match (&done, self.is_dirty()) {
                (Ok(_), false) => dg::SaveResult::Succeeded,
                _ => dg::SaveResult::Failed,
            };
            let _ = self.doc_guard.guard.finish_save(t, result);
        }
        done
    }

    fn ask_again(&mut self, action: Replace, p: &dg::Prompt) -> Changed {
        let asked = action.clone();
        self.doc_prompt = Some(DocPrompt::Unsaved { action });
        self.ask_unsaved(&asked, p);
        quiet()
    }

    /// Follows the guard's decision after an answer.
    fn settle(
        &mut self,
        action: Replace,
        effect: Result<dg::Effect, dg::Error>,
        save_to: Option<std::path::PathBuf>,
    ) -> Changed {
        let title = action.title();
        match effect {
            Ok(dg::Effect::Proceed(_)) => {
                // MEASURED today (new_unsaved 08): the answered question runs New/Open
                // again, so its help line shows before the result.
                if self.hud.chrome.is_some() && action.shows_help() {
                    if let Some(help) = crate::help_lines::help_line(title) {
                        self.hud.cmd.message(help);
                    }
                }
                let done = self.replace_now(action);
                self.report(done)
            }
            Ok(dg::Effect::Prompt(p)) => {
                self.hud
                    .cmd
                    .message("The document changed while waiting; asking again");
                self.ask_again(action, &p)
            }
            Ok(dg::Effect::Save(ticket)) => self.save_then_go_on(action, ticket, save_to),
            _ => {
                self.doc_guard.guard.cancel();
                // MEASURED today (edge/popups unsaved_prompts 03): the answered question
                // runs New/Open again, so its help line shows before "<verb> cancelled".
                if self.hud.chrome.is_some() && action.shows_help() {
                    if let Some(help) = crate::help_lines::help_line(title) {
                        self.hud.cmd.message(help);
                    }
                }
                if self.hud.chrome.is_some() && action == Replace::Exit {
                    // MEASURED file_commands.py cancel_exit.
                    self.hud.cmd.message(EXIT_CANCELLED);
                } else {
                    self.hud.cmd.message(format!("{title} cancelled"));
                }
                self.sync();
                quiet()
            }
        }
    }

    /// Saves for an approved Yes, then goes on only if everything unsaved was saved.
    fn save_then_go_on(
        &mut self,
        action: Replace,
        ticket: dg::SaveTicket,
        path: Option<std::path::PathBuf>,
    ) -> Changed {
        let title = action.title();
        let done = self.save_file(path, false);
        // file_commands._settle_unsaved: a `.3dm` answer writes the interchange copy
        // ("Exported ...") and goes on, exactly as today's app (RT-07).
        let exported = matches!(&done, Ok(m) if m.starts_with("Exported "));
        let result = match (&done, self.is_dirty() && !exported) {
            (Ok(_), false) => dg::SaveResult::Succeeded,
            _ => dg::SaveResult::Failed,
        };
        let effect = self.doc_guard.guard.finish_save(ticket, result);
        match done {
            Err(e) => {
                self.doc_guard.guard.cancel();
                self.hud.cmd.message(format!("{e}; {title} cancelled"));
                self.sync();
                quiet()
            }
            Ok(saved) if self.is_dirty() && !exported => {
                // Something the save did not capture: never discard it silently.
                self.hud.cmd.message(saved);
                self.doc_guard.guard.cancel();
                self.track_edits();
                let effect = self
                    .doc_guard
                    .guard
                    .request(action.action(), &self.doc_title());
                self.settle(action, effect, None)
            }
            Ok(saved) => {
                self.hud.cmd.message(saved);
                self.settle(action, effect, None)
            }
        }
    }

    /// The typed answer: Yes (save, then go on), No (discard, then go on), Cancel/empty
    /// (veto), or a path (save there, then go on).
    pub(super) fn unsaved_input(&mut self, action: Replace, line: &str) -> Changed {
        let word = line.trim().to_ascii_lowercase();
        self.track_edits();
        match word.as_str() {
            "" | "c" | "cancel" => {
                let effect = self.doc_guard.guard.answer(dg::Answer::Cancel);
                self.settle(action, effect, None)
            }
            "n" | "no" | "dontsave" | "don't save" => {
                let effect = self.doc_guard.guard.answer(dg::Answer::No);
                self.settle(action, effect, None)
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
                        // The file picker was cancelled: not a save; the action stops.
                        let effect = self.doc_guard.guard.answer(dg::Answer::Cancel);
                        return self.settle(action, effect, None);
                    }
                }
                if path.is_none() && untitled {
                    // Ask again: a path is needed (the dialog is not available here).
                    self.doc_prompt = Some(DocPrompt::Unsaved { action });
                    self.sync();
                    self.hud
                        .cmd
                        .message("Untitled: type the path to save to (or No / Cancel)".to_string());
                    return quiet();
                }
                let effect = self.doc_guard.guard.answer(dg::Answer::Yes);
                self.settle(action, effect, path)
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
        // The system chooser opens on the next loop turn (App::deferred_file).
        let ask = |a: &mut App, line: &str| {
            typed(a, line);
            a.run_deferred_file();
        };
        a.file_chooser = |_, _, _, _| Chosen::Cancelled;
        for (cmd, want) in [
            ("SaveAs", "SaveAs cancelled"),
            ("Import", "Import cancelled"),
            ("Export", "Export cancelled"),
        ] {
            if cmd == "Export" {
                typed(&mut a, "SelAll\n");
            }
            ask(&mut a, &format!("{cmd}\n"));
            assert_eq!(last(&a), want);
        }
        assert!(
            a.is_dirty() && a.scene.doc.objects.len() == 1,
            "nothing changed"
        );
        a.file_chooser = |_, _, _, _| Chosen::Unavailable;
        ask(&mut a, "SaveAs\n");
        let t = last(&a);
        assert!(
            t.starts_with("No file dialog is available") && t.contains("SaveAs <path>"),
            "{t}"
        );
        ask(&mut a, "Import\n");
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
        ask(&mut a, "SaveAs\n");
    }

    /// MEASURED today (run9 lifecycle/save_cycle 07): Open's echo and help line show
    /// before the system chooser opens. The chooser blocks the loop, so it waits for
    /// the next turn: the typed line finishes first, then `run_deferred_file` asks.
    #[test]
    fn the_system_chooser_opens_after_the_echo() {
        use super::super::Chosen;
        use std::sync::atomic::{AtomicUsize, Ordering};
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        let mut a = app();
        a.dialogs = true;
        a.file_chooser = |_, _, _, _| {
            ASKED.fetch_add(1, Ordering::SeqCst);
            Chosen::Cancelled
        };
        typed(&mut a, "Open\n");
        let t = a.hud.cmd.transcript().to_vec();
        assert!(t.iter().any(|l| l == "> Open"), "{t:?}");
        assert!(
            t.iter().any(|l| l.starts_with("Open: ")),
            "the help line: {t:?}"
        );
        assert_eq!(ASKED.load(Ordering::SeqCst), 0, "no chooser yet");
        assert!(a.deferred_file.is_some());
        a.run_deferred_file();
        assert_eq!(ASKED.load(Ordering::SeqCst), 1, "the chooser opens next");
        assert_eq!(last(&a), "Open cancelled");
    }

    /// The display data the renderer draws (shaded faces, wires) only names objects the
    /// document has, and the colour lists the renderer indexes cover them. A document
    /// replace that kept the old display panicked in render.rs (New -> No, edge hunt).
    fn assert_display_in_step(a: &App, when: &str) {
        let n = a.scene.doc.objects.len();
        for (what, owners) in [
            ("shaded", &a.scene.shaded.owner),
            ("wires", &a.scene.wires.owner),
        ] {
            assert!(
                owners.iter().all(|&o| (o as usize) < n),
                "{when}: {what} display names objects the {n}-object document lacks"
            );
        }
        for wires in [false, true] {
            assert_eq!(
                a.scene.colors(crate::Mode::Shaded, wires).len(),
                n,
                "{when}"
            );
        }
        assert!(a.scene.upload_dirty, "{when}: the new display is uploaded");
        assert!(
            a.scene.selected.iter().all(|&k| (k as usize) < n),
            "{when}: selection names objects the document lacks"
        );
    }

    /// Edge hunt crash: two boxes, New, No -> the renderer indexed the old shaded owners
    /// into the new empty document's colours. Typed through the real command line.
    #[test]
    fn new_discard_rebuilds_the_display() {
        let mut a = app();
        typed(
            &mut a,
            "Box\n0,0,0\n2,2,0\n2\nBox\n-6,0,0\n-4,2,0\n2\nSelAll\n",
        );
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert!(!a.scene.shaded.owner.is_empty());
        a.scene.upload_dirty = false;
        typed(&mut a, "New\n");
        assert_eq!(last(&a), "Save changes to Untitled? (Yes/No/Cancel)");
        typed(&mut a, "No\n");
        assert_eq!(a.scene.doc.objects.len(), 0, "{}", last(&a));
        assert_display_in_step(&a, "New -> No");
        assert!(a.scene.shaded.owner.is_empty() && a.scene.wires.owner.is_empty());
    }

    /// New after Open (a .3dm through the loader and a foreign file through the import
    /// route) leaves no display of the opened objects behind.
    #[test]
    fn new_after_open_rebuilds_the_display() {
        use super::super::load_open_tests::public_fixture;
        for f in ["dxf_export/curves.3dm", "dxf_import/mixed.dxf"] {
            let mut a = app();
            typed(&mut a, &format!("Open {}\n", public_fixture(f).display()));
            assert!(!a.scene.doc.objects.is_empty(), "{f}: {}", last(&a));
            assert_display_in_step(&a, f);
            typed(&mut a, "Box\n0,0,0\n2,2,0\n2\nSelAll\n");
            a.scene.upload_dirty = false;
            typed(&mut a, "New\nNo\n");
            assert_eq!(a.scene.doc.objects.len(), 0, "{f}: {}", last(&a));
            assert_display_in_step(&a, &format!("{f} then New"));
        }
    }

    /// Copy, New -> No, Paste: the pasted object draws with the new document's display.
    #[test]
    fn paste_after_new_draws_in_the_new_document() {
        let mut a = app();
        typed(
            &mut a,
            "Box\n0,0,0\n2,2,0\n2\nBox\n-6,0,0\n-4,2,0\n2\nSelAll\nCopyToClipboard\n",
        );
        typed(&mut a, "New\nNo\n");
        assert_display_in_step(&a, "after New");
        typed(&mut a, "Paste\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "{}", last(&a));
        assert_display_in_step(&a, "after Paste");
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
        assert_eq!(last(&a), NEW_DONE);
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

    /// #1143 acceptance 1 and 2: each of Close / Open / New / Exit asks Save / Don't Save
    /// / Cancel (the app's wording), and Cancel -- typed, Esc, or the dialog's button --
    /// leaves the document and the app exactly as they were.
    #[test]
    fn close_open_new_exit_ask_and_cancel_leaves_everything() {
        let d = scratch("each");
        let other = d.join("other.3dm");
        let mut a = app();
        typed(&mut a, "Point\n5,5,0\n");
        typed(&mut a, &format!("Save {}\n", other.display()));
        for (cmd, cancel) in [
            ("Close", "Cancel\n"),
            (&format!("Open {}", other.display()) as &str, "\u{1b}"),
            ("New", "c\n"),
            ("Exit", "\n"),
        ] {
            let mut a = dirty_app();
            let before = a.edit_state();
            typed(&mut a, &format!("{cmd}\n"));
            assert_eq!(
                last(&a),
                "Save changes to Untitled? (Yes/No/Cancel)",
                "{cmd}"
            );
            assert!(!a.exit_approved(), "{cmd}: asked, not done");
            typed(&mut a, cancel);
            let title = cmd.split(' ').next().unwrap();
            assert_eq!(last(&a), format!("{title} cancelled"));
            assert!(!a.exit_approved(), "{cmd}: the app stays");
            assert!(a.is_dirty() && a.edit_state() == before, "{cmd}: work kept");
            assert_eq!(a.scene.doc.objects.len(), 1, "{cmd}: document kept");
            assert!(matches!(
                a.scene.doc.objects[0].geometry,
                crate::document::Geometry::Curve(_)
            ));
            // Asking again works: nothing was left half-approved.
            typed(&mut a, &format!("{cmd}\n"));
            assert_eq!(
                last(&a),
                "Save changes to Untitled? (Yes/No/Cancel)",
                "{cmd}"
            );
        }
        // The window's question carries the app's labels and wording.
        let mut a = dirty_app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        typed(&mut a, "Close\n");
        let q = a.hud.dialog.as_ref().expect("the question");
        assert_eq!(q.heading(), "Save changes to Untitled?");
        let (body, labels) = q.question_text().unwrap();
        assert_eq!(body, "Your changes will be lost if you don't save them.");
        assert_eq!(labels, &["Cancel", "Don't Save", "Save"].map(String::from));
        std::fs::remove_dir_all(&d).ok();
    }

    /// MEASURED today (edge/popups unsaved_prompts): with the window's question up, New
    /// and Open say "<verb>: answer the Save changes question"; Esc runs the command
    /// again, so its help line shows before "<verb> cancelled".
    #[test]
    fn window_question_wording_matches_today_for_new_and_open() {
        for cmd in ["New", "Open"] {
            let mut a = dirty_app();
            a.width = 1280;
            a.enable_chrome().unwrap();
            a.resize(1280, 800);
            typed(&mut a, &format!("{cmd}\n"));
            assert!(a.hud.dialog.is_some(), "{cmd}: the question");
            assert_eq!(last(&a), format!("{cmd}: answer the Save changes question"));
            a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
            assert!(a.hud.dialog.is_none(), "{cmd}: Esc answers Cancel");
            let t = a.hud.cmd.transcript();
            let n = t.len();
            assert_eq!(t[n - 1], format!("{cmd} cancelled"));
            assert_eq!(
                Some(t[n - 2].clone()),
                crate::help_lines::help_line(cmd),
                "{cmd}: help line first"
            );
            assert!(a.is_dirty(), "{cmd}: work kept");
        }
    }

    /// MEASURED today (new_unsaved 04/05/08): with the window's question up, Exit says
    /// "Preparing to exit ..." and Esc "Exit cancelled; any Save in progress continues";
    /// New answered Don't Save runs again (help line) then names today's result.
    #[test]
    fn window_question_wording_matches_today_for_exit_and_new_done() {
        use narwhal_ui_core::routing::Key;
        let mut a = dirty_app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        typed(&mut a, "Exit\n");
        assert!(a.hud.dialog.is_some(), "the question");
        assert_eq!(last(&a), EXIT_PREPARING);
        a.key(Key::Esc, 0, "");
        assert!(a.hud.dialog.is_none() && !a.exit_approved());
        assert_eq!(last(&a), EXIT_CANCELLED);
        typed(&mut a, "New\n");
        assert!(a.hud.dialog.is_some(), "New: the question");
        a.key(Key::Other, 0, "n");
        assert!(a.hud.dialog.is_none(), "N answers Don't Save");
        let t = a.hud.cmd.transcript();
        let n = t.len();
        assert_eq!(t[n - 1], NEW_DONE);
        assert_eq!(Some(t[n - 2].clone()), crate::help_lines::help_line("New"));
        assert!(!a.is_dirty());
    }

    /// Save goes through the guard: after a good Save, Exit needs no question; a failed
    /// Save leaves the work unsaved and Exit still asks.
    #[test]
    fn ordinary_save_settles_the_guard_only_when_it_succeeds() {
        let d = scratch("plain");
        let mut a = dirty_app();
        let bad = d.join("missing-folder").join("x.3dm");
        typed(&mut a, &format!("SaveAs {}\n", bad.display()));
        assert!(
            a.is_dirty() && a.doc_guard.guard.is_dirty(),
            "a failed save saved nothing"
        );
        typed(&mut a, "Exit\n");
        assert_eq!(last(&a), "Save changes to Untitled? (Yes/No/Cancel)");
        typed(&mut a, "Cancel\n");
        // A project file (a `.3dm` SaveAs is an interchange copy, RT-07).
        typed(
            &mut a,
            &format!("SaveAs {}\n", d.join("ok.narwhal").display()),
        );
        assert!(!a.is_dirty() && !a.doc_guard.guard.is_dirty());
        typed(&mut a, "Exit\n");
        assert!(a.exit_approved());
        std::fs::remove_dir_all(&d).ok();
    }
}
