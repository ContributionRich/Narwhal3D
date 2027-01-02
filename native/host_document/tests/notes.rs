// SPDX-License-Identifier: GPL-3.0-or-later
//! The document's notes (openNURBS `ON_3dmNotes`): read, changed in one Undo step, saved as
//! `.3dm` with what the file keeps beside them.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::testing::{notes_in_words, write_notes_fixture};
use narwhal_host_document::{Document, Notes};

fn set(doc: &mut Document, text: &str, locked: bool) {
    let mut t = doc.begin("Notes");
    t.set_notes(text, locked).unwrap();
    t.commit();
}

#[test]
fn notes_are_read_changed_undone_and_saved() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("notes");
    let (from, to) = (s.file("from.3dm"), s.file("to.3dm"));
    write_notes_fixture(&from, "<b>A</b>\r\nB", true, true).unwrap();
    let mut doc = Document::open_3dm(&from).unwrap();
    let read = Notes {
        text: "<b>A</b>\r\nB".into(),
        locked: true,
        html: true,
    };
    assert_eq!(*doc.notes(), read);
    // Unchanged: saved as they were.
    doc.save_3dm(&to).unwrap();
    let place = "visible 1 window 11 22 333 444";
    let words = format!("html 1 locked 1 {place}: <b>A</b>\r\nB");
    assert_eq!(notes_in_words(&to).unwrap(), words);

    let steps = doc.undo_count();
    set(&mut doc, "C", false);
    assert_eq!(doc.undo_count(), steps + 1);
    set(&mut doc, "C", false);
    assert_eq!(doc.undo_count(), steps + 1, "the same again: no step");
    doc.save_3dm(&to).unwrap();
    let words = format!("html 1 locked 0 {place}: C");
    assert_eq!(notes_in_words(&to).unwrap(), words);
    doc.undo().unwrap();
    assert_eq!(*doc.notes(), read);

    // No text: no notes, so neither a lock nor HTML.
    set(&mut doc, "", true);
    assert_eq!(*doc.notes(), Notes::default());
    doc.save_3dm(&to).unwrap();
    assert!(notes_in_words(&to).unwrap().starts_with("html 0 locked 0"));
    let empty = Document::open_3dm(&to).unwrap();
    assert_eq!(*empty.notes(), Notes::default());
    let mut t = doc.begin("Notes");
    assert!(t.set_notes("a\0b", false).is_err());
    t.cancel();
    assert_eq!(*doc.notes(), Notes::default());
}
