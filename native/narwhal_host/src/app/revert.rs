// SPDX-License-Identifier: GPL-3.0-or-later
//! Revert (#1508): discard the unsaved changes and reopen the saved file.
//!
//! MEASURED (help): Revert discards changes and reverts to the previously saved document;
//! the command-line form -Revert gives no warning.
//! OURS: an Untitled document is refused (there is no saved file); a document with no
//! unsaved changes is left as it is and the command says so; the question reads
//! "Discard changes and revert to <name>? (Yes/No)" and anything but Yes keeps the
//! document; the reopen is exactly Open's (a fresh history: no Undo back to the changes).
use super::docstate::DocPrompt;
use super::{App, Changed};
use std::path::PathBuf;

impl App {
    /// `Revert` (asks first) or `-Revert` (`ask` false: no warning).
    pub(super) fn revert(&mut self, ask: bool) -> Result<String, String> {
        self.drain_save();
        let path = self
            .doc_file()
            .ok_or("Revert: the document has not been saved yet; there is nothing to revert to")?;
        let name = file_name(&path);
        if !self.is_dirty() {
            return Ok(format!(
                "Revert: no changes since {name} was saved; nothing to revert"
            ));
        }
        if !ask {
            return self.revert_now(path);
        }
        self.doc_prompt = Some(DocPrompt::Revert(path));
        self.hud.cmd.message(revert_question(&name));
        Ok(String::new())
    }

    fn revert_now(&mut self, path: PathBuf) -> Result<String, String> {
        self.open_file(Some(path)).map(|m| {
            if m.is_empty() {
                m
            } else {
                format!("Revert: {m}")
            }
        })
    }

    /// The typed answer to the Revert question.
    pub(super) fn revert_input(&mut self, path: PathBuf, line: &str) -> Changed {
        let yes = ["yes", "y"].iter().any(|w| line.eq_ignore_ascii_case(w));
        let msg = if yes {
            self.revert_now(path).unwrap_or_else(|e| e)
        } else {
            "Revert cancelled".to_string()
        };
        if !msg.is_empty() {
            self.hud.cmd.message(msg);
        }
        self.sync();
        Changed {
            redraw: true,
            geometry: yes,
            upload: yes,
        }
    }
}

fn file_name(p: &std::path::Path) -> String {
    p.file_name()
        .map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into())
}

pub(super) fn revert_question(name: &str) -> String {
    format!("Discard changes and revert to {name}? (Yes/No)")
}

pub(super) fn question_of(path: &std::path::Path) -> String {
    revert_question(&file_name(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap()
    }

    fn saved(a: &mut App) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nw-revert-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("part.narwhal");
        typed(a, "Line\n0,0,0\n4,0,0\n");
        typed(a, &format!("Save {}\n", p.display()));
        assert!(!a.is_dirty());
        p
    }

    /// Revert asks; Yes reopens the saved file: the change is gone and there is no Undo
    /// back to it. No keeps the change.
    #[test]
    fn revert_asks_then_reopens_the_saved_file() {
        let mut a = app();
        let p = saved(&mut a);
        typed(&mut a, "Line\n0,0,0\n0,4,0\n");
        assert!(a.is_dirty());
        typed(&mut a, "Revert\n");
        assert_eq!(
            last(&a),
            "Discard changes and revert to part.narwhal? (Yes/No)"
        );
        typed(&mut a, "No\n");
        assert_eq!(last(&a), "Revert cancelled");
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert!(a.is_dirty());
        typed(&mut a, "Revert\n");
        typed(&mut a, "Yes\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        assert!(!a.is_dirty());
        assert!(last(&a).starts_with("Revert: Opened "), "{}", last(&a));
        assert_eq!(a.history.authority.as_ref().unwrap().doc.undo_count(), 0);
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    /// -Revert gives no warning; Untitled and unchanged documents are left alone.
    #[test]
    fn dash_revert_and_refusals() {
        let mut a = app();
        typed(&mut a, "Revert\n");
        assert_eq!(
            last(&a),
            "Revert: the document has not been saved yet; there is nothing to revert to"
        );
        let p = saved(&mut a);
        typed(&mut a, "Revert\n");
        assert_eq!(
            last(&a),
            "Revert: no changes since part.narwhal was saved; nothing to revert"
        );
        typed(&mut a, "Line\n0,0,0\n0,4,0\n");
        typed(&mut a, "-Revert\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert!(!a.is_dirty());
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }
}
