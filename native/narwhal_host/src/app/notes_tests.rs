// SPDX-License-Identifier: GPL-3.0-or-later
//! DocumentNotes (#100) as used: the window by pointer and keys, the typed options, the
//! lock, Undo and Redo, both kinds of file, and notes another application wrote.
use super::*;
use crate::app::tests::{app, last, typed};
use narwhal_host_chrome::panels::notes_dialog::{NotesPart, HEADING, LOCKED};
use narwhal_host_document as hd;
use std::path::PathBuf;

fn mono(t: &str, px: f64) -> f64 {
    t.chars().count() as f64 * px * 0.6
}

fn notes(a: &App) -> (String, bool, bool) {
    let n = a.history.authority.as_ref().unwrap().doc.notes();
    (n.text.clone(), n.locked, n.html)
}

fn steps(a: &App) -> usize {
    a.history.authority.as_ref().unwrap().doc.undo_count()
}

/// An app with its window, `DocumentNotes` open and drawn.
fn opened(a: &mut App) {
    if a.hud.chrome.is_none() {
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
    }
    typed(a, "DocumentNotes\n");
    draw(a);
    assert_eq!(a.hud.dialog.as_ref().unwrap().heading(), HEADING);
}

fn draw(a: &mut App) {
    a.hud.encode(a.width, a.height, &mut mono).unwrap();
}

fn window(a: &App) -> &NotesDialog {
    match a.hud.dialog.as_ref() {
        Some(Dialog::Notes(n)) => n,
        d => panic!("the notes window: {d:?}"),
    }
}

/// Characters as the window gets them, drawn after each.
fn write(a: &mut App, text: &str) {
    for c in text.chars() {
        match c {
            '\n' => a.key(Key::Ret, 0, ""),
            ' ' => a.key(Key::Space, 0, " "),
            c => a.key(Key::Other, 0, &c.to_string()),
        };
        draw(a);
    }
}

fn press(a: &mut App, part: NotesPart) {
    let r = window(a).rect_of(part).expect("drawn");
    let (x, y) = ((r[0] + r[2]) / 2.0, a.height as f64 - (r[1] + r[3]) / 2.0);
    a.press_with(x, y, false, false);
    a.release(x, y);
    if a.dialog_open() {
        draw(a);
    }
}

struct Files(PathBuf);

impl Files {
    fn new(label: &str) -> Self {
        let name = format!("nw notes-{}-{label}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        Files(dir)
    }
    fn named(&self, file: &str) -> String {
        self.0.join(file).display().to_string()
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// Typed in the window, OK: one Undo step; OK without a change, Cancel and Esc: none.
#[test]
fn the_window_edits_in_one_undo_step() {
    let mut a = app();
    let n = steps(&a);
    opened(&mut a);
    write(&mut a, "Roof \"A\"\nwalls");
    press(&mut a, NotesPart::Ok);
    assert!(!a.dialog_open());
    assert_eq!(notes(&a), ("Roof \"A\"\nwalls".into(), false, false));
    assert_eq!(last(&a), "DocumentNotes: changed");
    assert_eq!(steps(&a), n + 1);
    typed(&mut a, "Undo\n");
    assert_eq!(notes(&a).0, "");
    typed(&mut a, "Redo\n");
    assert_eq!(notes(&a).0, "Roof \"A\"\nwalls");

    opened(&mut a);
    assert_eq!(window(&a).text.text(), "Roof \"A\"\nwalls");
    press(&mut a, NotesPart::Ok);
    assert_eq!(last(&a), "DocumentNotes: nothing changed");
    opened(&mut a);
    write(&mut a, "lost");
    press(&mut a, NotesPart::Cancel);
    assert_eq!(last(&a), "DocumentNotes cancelled");
    opened(&mut a);
    write(&mut a, "lost");
    a.key(Key::Esc, 0, "");
    assert!(!a.dialog_open());
    assert_eq!(notes(&a).0, "Roof \"A\"\nwalls");
    assert_eq!(steps(&a), n + 1);

    // Ctrl+Enter is OK too.
    opened(&mut a);
    write(&mut a, "New ");
    a.key(Key::Ret, MOD_CTRL, "");
    assert!(!a.dialog_open());
    assert_eq!(notes(&a).0, "New Roof \"A\"\nwalls");
}

/// The caret, the selection and the clipboard, by keys and by pointer.
#[test]
fn the_window_selects_copies_and_pastes() {
    let mut a = app();
    opened(&mut a);
    write(&mut a, "abcd\nefgh");
    a.key(Key::Up, 0, "");
    a.key(Key::Left, MOD_SHIFT, "");
    a.key(Key::Left, MOD_SHIFT, "");
    a.key(Key::C, MOD_CTRL, "c");
    assert_eq!(a.clipboard.get().as_deref(), Some("cd"));
    a.key(Key::X, MOD_CTRL, "x");
    draw(&mut a);
    a.key(Key::Down, 0, "");
    a.key(Key::V, MOD_CTRL, "v");
    assert_eq!(window(&a).text.text(), "ab\nefcdgh");
    draw(&mut a);
    a.key(Key::Home, MOD_CTRL, "");
    a.key(Key::Del, 0, "");
    a.key(Key::End, MOD_CTRL | MOD_SHIFT, "");
    assert_eq!(window(&a).text.selection(), Some((0, 8)));
    a.key(Key::A, MOD_CTRL, "a");
    a.clipboard.set("one\r\ntwo\tthree".into());
    a.key(Key::V, MOD_CTRL, "v");
    assert_eq!(window(&a).text.text(), "one\ntwo\tthree");
    draw(&mut a);

    // A drag from after "o" of the first row to after "tw" of the second. It ends over OK,
    // which that does not press.
    let r = window(&a).rect_of(NotesPart::Text).unwrap();
    let at = |chars: f64, row: f64| {
        let x = r[0] + 7.0 + chars * 12.0 * 0.6;
        (x, a.height as f64 - (r[3] - 3.5 - (row + 0.5) * 17.0))
    };
    let ((x, y), (to_x, to_y)) = (at(1.0, 0.0), at(2.0, 1.0));
    a.press_with(x, y, false, false);
    a.cursor(to_x, to_y);
    assert_eq!(window(&a).text.selection(), Some((1, 6)));
    let ok = window(&a).rect_of(NotesPart::Ok).unwrap();
    a.release(ok[0] + 2.0, a.height as f64 - ok[1] - 2.0);
    assert!(a.dialog_open());
    a.cursor(x, y);
    assert_eq!(window(&a).text.selection(), Some((1, 6)), "let go");
}

/// Long notes scroll: by the wheel, and with the caret.
#[test]
fn long_notes_scroll() {
    let mut a = app();
    typed(&mut a, "-DocumentNotes Set line\n");
    let text: Vec<String> = (0..100).map(|n| format!("line {n}")).collect();
    let step = a.history.authority.as_mut().unwrap();
    step.step("x", |t| t.set_notes(&text.join("\n"), false))
        .unwrap();
    opened(&mut a);
    let (first, fits, all) = window(&a).scrolled();
    assert_eq!((first, all), (0, 100));
    assert!((10..40).contains(&fits), "{fits}");
    a.wheel(640.0, 400.0, -1.0, 0);
    draw(&mut a);
    assert_eq!(window(&a).scrolled().0, 3);
    a.wheel(640.0, 400.0, -1000.0, 0);
    draw(&mut a);
    assert_eq!(window(&a).scrolled().0, 100 - fits);
    a.key(Key::Home, MOD_CTRL, "");
    draw(&mut a);
    assert_eq!(window(&a).scrolled().0, 0);
    for _ in 0..fits {
        a.key(Key::Down, 0, "");
    }
    draw(&mut a);
    assert_eq!(window(&a).scrolled().0, 1, "one row past the last shown");
}

/// Locked notes can be read and copied; they change once Locked is off.
#[test]
fn locked_notes_do_not_change_in_the_window() {
    let mut a = app();
    typed(
        &mut a,
        "-DocumentNotes Set keep\n-DocumentNotes Locked=Yes\n",
    );
    assert_eq!(notes(&a), ("keep".into(), true, false));
    let n = steps(&a);
    opened(&mut a);
    a.clipboard.set("pasted".into());
    for (key, mods, text) in [
        (Key::Other, 0, "z"),
        (Key::Ret, 0, ""),
        (Key::Del, 0, ""),
        (Key::V, MOD_CTRL, "v"),
        (Key::X, MOD_CTRL, "x"),
        (Key::BackSpace, 0, ""),
    ] {
        a.key(Key::A, MOD_CTRL, "a");
        assert_eq!(window(&a).error, "");
        a.key(key, mods, text);
        assert_eq!(window(&a).error, LOCKED, "{key:?}");
        assert_eq!(window(&a).text.text(), "keep", "{key:?}");
    }
    a.key(Key::C, MOD_CTRL, "c");
    assert_eq!(a.clipboard.get().as_deref(), Some("keep"));
    press(&mut a, NotesPart::Ok);
    assert_eq!(steps(&a), n);

    // Unlock with the box, edit, lock again: one step.
    opened(&mut a);
    press(&mut a, NotesPart::Locked);
    write(&mut a, "I ");
    press(&mut a, NotesPart::Locked);
    press(&mut a, NotesPart::Ok);
    assert_eq!(notes(&a), ("I keep".into(), true, false));
    assert_eq!(steps(&a), n + 1);
    // By keys: Tab to the box, Space takes it off; Tab twice more is OK.
    opened(&mut a);
    a.key(Key::Tab, 0, "");
    a.key(Key::Space, 0, " ");
    a.key(Key::Tab, 0, "");
    a.key(Key::Tab, 0, "");
    a.key(Key::Ret, 0, "");
    assert!(!a.dialog_open());
    assert_eq!(notes(&a), ("I keep".into(), false, false));
    assert_eq!(last(&a), "DocumentNotes: unlocked");
}

/// The command line's options, each an Undo step, and what it refuses.
#[test]
fn the_typed_options() {
    let mut a = app();
    let n = steps(&a);
    typed(&mut a, "-DocumentNotes\n");
    let said = a.hud.cmd.transcript().join("\n");
    assert!(said.contains("The model has no notes"), "{said}");
    assert!(a.prompt().contains("( Set  Add  Clear  Locked=No )"));
    typed(&mut a, "Locked=Yes\n");
    assert!(a
        .hud
        .cmd
        .transcript()
        .iter()
        .any(|l| l == "DocumentNotes: there are no notes to lock"));
    typed(&mut a, "Set\n");
    assert!(a.prompt().starts_with("New notes"), "{}", a.prompt());
    typed(&mut a, "\"First\" line\n");
    assert_eq!(notes(&a).0, "\"First\" line");
    assert_eq!(a.prompt(), "Command:");
    typed(&mut a, "-DocumentNotes\nAdd\nsecond\n");
    typed(&mut a, "-DocumentNotes add Third one\n");
    assert_eq!(notes(&a).0, "\"First\" line\nsecond\nThird one");
    assert_eq!(steps(&a), n + 3);
    typed(&mut a, "-DocumentNotes\n");
    let said = a.hud.cmd.transcript().join("\n");
    assert!(
        said.contains("\"First\" line\nsecond\nThird one\n"),
        "{said}"
    );
    typed(&mut a, "\n");
    assert_eq!(a.prompt(), "Command:");

    typed(&mut a, "-DocumentNotes Locked\n");
    assert!(notes(&a).1);
    assert_eq!(last(&a), "DocumentNotes: locked");
    for refused in [
        "Set other",
        "Add other",
        "Clear",
        "Set",
        "Locked=maybe",
        "Wrong",
    ] {
        typed(&mut a, &format!("-DocumentNotes {refused}\n"));
        assert!(
            a.prompt().contains("Locked=Yes )"),
            "{refused}: {}",
            a.prompt()
        );
        let said = a.hud.cmd.transcript().join("\n");
        let why = match refused {
            "Wrong" => "\"Wrong\" is not Set, Add, Clear or Locked",
            "Locked=maybe" => "Locked is Yes or No, not \"maybe\"",
            _ => "the notes are locked: Locked=No first",
        };
        assert!(said.ends_with(&format!("{why}\n{}", a.prompt())), "{said}");
        a.key(Key::Esc, 0, "");
        assert_eq!(last(&a), "DocumentNotes cancelled");
    }
    assert_eq!(steps(&a), n + 4);
    typed(&mut a, "-DocumentNotes Locked No\n-DocumentNotes Clear\n");
    assert_eq!(notes(&a), (String::new(), false, false));
    assert_eq!(steps(&a), n + 6);
    typed(&mut a, "-DocumentNotes Clear\n");
    assert_eq!(last(&a), "DocumentNotes: nothing changed");
    assert_eq!(steps(&a), n + 6);
    // With the window on, typed options still need no window.
    opened(&mut a);
    a.key(Key::Esc, 0, "");
    typed(&mut a, "DocumentNotes Set typed\n");
    assert!(!a.dialog_open());
    assert_eq!(notes(&a).0, "typed");
    typed(&mut a, "-DocumentNotes\n");
    assert!(!a.dialog_open());
}

/// Saved and read back as `.narwhal` and as `.3dm`, text and lock.
#[test]
fn notes_survive_both_kinds_of_file() {
    if !hd::opennurbs_available() {
        return;
    }
    let f = Files::new("saved");
    for kind in ["narwhal", "3dm"] {
        let file = f.named(&format!("model.{kind}"));
        let mut a = app();
        typed(
            &mut a,
            "Point\n0,0,0\n-DocumentNotes Set Größe: 5 µm\n-DocumentNotes Add two\n-DocumentNotes Locked=Yes\n",
        );
        typed(&mut a, &format!("SaveAs {file}\n"));
        let mut b = app();
        typed(&mut b, &format!("Open {file}\n"));
        assert_eq!(
            notes(&b),
            ("Größe: 5 µm\ntwo".into(), true, false),
            "{kind}: {}",
            last(&b)
        );
        // Cleared and saved again: gone from the file.
        typed(&mut b, "-DocumentNotes Locked=No\n-DocumentNotes Clear\n");
        let cleared = f.named(&format!("cleared.{kind}"));
        typed(&mut b, &format!("SaveAs {cleared}\n"));
        let mut c = app();
        typed(&mut c, &format!("Open {cleared}\n"));
        assert_eq!(c.scene.doc.objects.len(), 1, "{kind}");
        assert_eq!(notes(&c), (String::new(), false, false), "{kind}");
    }
}

/// Another application's notes: shown as they are, line ends, characters that cannot be
/// typed, HTML and its window's place kept.
#[test]
fn notes_of_another_application_keep_what_they_have() {
    if !hd::opennurbs_available() {
        return;
    }
    let f = Files::new("foreign");
    let file = f.named("other.3dm");
    let text = "<p>5\u{a0}m</p>\r\n<p>two</p>";
    hd::testing::write_notes_fixture(file.as_ref(), text, true, false).unwrap();
    let mut a = app();
    typed(&mut a, &format!("Open {file}\n"));
    assert_eq!(notes(&a), (text.into(), false, true));
    typed(&mut a, "-DocumentNotes\n\n");
    let said = a.hud.cmd.transcript().join("\n");
    assert!(
        said.contains("<p>5\u{a0}m</p>\n<p>two</p>\n(HTML from another application)"),
        "{said}"
    );
    let n = steps(&a);
    opened(&mut a);
    assert!(window(&a).html);
    assert_eq!(window(&a).text.text(), "<p>5\u{a0}m</p>\n<p>two</p>");
    press(&mut a, NotesPart::Ok);
    assert_eq!(steps(&a), n, "opened and closed: nothing changed");
    opened(&mut a);
    write(&mut a, "!");
    press(&mut a, NotesPart::Ok);
    typed(&mut a, "-DocumentNotes Add three\n");
    let saved = f.named("saved.3dm");
    typed(&mut a, &format!("SaveAs {saved}\n"));
    let words = hd::testing::notes_in_words(saved.as_ref()).unwrap();
    assert_eq!(
        words,
        format!("html 1 locked 0 visible 1 window 11 22 333 444: !{text}\r\nthree")
    );
}

/// The help line, and File > Notes: on, without the "(Not implemented)" mark, leading here.
#[test]
fn it_has_a_help_line_and_an_enabled_menu_row() {
    use narwhal_host_chrome::content::MenuRow;
    assert!(crate::help_lines::help_line(NAME).is_some());
    let mut a = app();
    a.width = 1280;
    a.enable_chrome().unwrap();
    a.resize(1280, 800);
    let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
    let file = &menus.iter().find(|(n, _)| n == "File").unwrap().1;
    let rows: Vec<_> = file
        .iter()
        .filter_map(|r| match r {
            MenuRow::Item { label, enabled, .. } if label.starts_with("Notes") => {
                Some((label.as_str(), *enabled))
            }
            _ => None,
        })
        .collect();
    assert_eq!(rows, [("Notes", true)]);
    a.run_chrome_command("documentnotes");
    assert_eq!(a.hud.dialog.as_ref().unwrap().heading(), HEADING);
}
