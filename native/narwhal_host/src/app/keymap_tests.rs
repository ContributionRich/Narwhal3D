// SPDX-License-Identifier: GPL-3.0-or-later
//! The user's keyboard shortcuts through the window's key events and the settings files.

use super::tests::typed;
use super::App;
use crate::keys::{press, Press};
use narwhal_host_chrome::panels::keyboard_dialog::KeyboardHit;
use narwhal_host_chrome::panels::options_dialog::OptionsHit;
use narwhal_host_chrome::Dialog;
use narwhal_ui_core::user_keymap::{Binding, Context, KeyChord, KeymapDocument, Preset};
use std::path::PathBuf;
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey};

struct Folder(PathBuf);

impl Folder {
    fn new(label: &str) -> Self {
        let name = format!("nw-keymap-{}-{label}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }
    fn keymap(&self) -> PathBuf {
        self.0.join("keymap.json")
    }
    /// A session that keeps its settings here, as a start of the app does.
    fn session(&self) -> App {
        let mut a = crate::keys::tests::chrome_app();
        a.load_prefs(self.0.join("prefs.json"));
        a
    }
    fn with(&self, bindings: &[(Context, &str, &str)]) -> App {
        let mut k = Preset::NarwhalDefault.document().unwrap();
        for (context, keys, command) in bindings {
            let keys = KeyChord::parse(keys).unwrap();
            k.bindings.retain(|b| b.chord != keys);
            k.bindings.push(Binding::new(*context, keys, *command));
        }
        std::fs::write(self.keymap(), k.to_json().unwrap()).unwrap();
        self.session()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

const CTRL: ModifiersState = ModifiersState::CONTROL;
const ALT: ModifiersState = ModifiersState::ALT;
const NONE: ModifiersState = ModifiersState::empty();

fn hit(a: &mut App, key: &str, code: KeyCode, mods: ModifiersState) {
    let mut p = Press::new(Key::Character(key.into()), code);
    p.mods = mods;
    p.text = (mods == NONE).then(|| key.to_string());
    press(a, &p);
}

fn named(a: &mut App, key: NamedKey, code: KeyCode, mods: ModifiersState) {
    let mut p = Press::new(Key::Named(key), code);
    p.mods = mods;
    press(a, &p);
}

fn part(a: &mut App, part: KeyboardHit) {
    a.hud
        .encode(a.width, a.height, &mut super::tests::mono)
        .unwrap();
    let Some(Dialog::Keyboard(k)) = &a.hud.dialog else {
        panic!("the keyboard shortcuts are open");
    };
    let r = k.rect_of(part).unwrap_or_else(|| panic!("{part:?} drawn"));
    let (x, y) = ((r[0] + r[2]) / 2.0, a.height as f64 - (r[1] + r[3]) / 2.0);
    a.press_with(x, y, false, false);
    a.release(x, y);
}

fn last(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap_or_default()
}

fn boxes(a: &mut App) {
    typed(a, "Box\n0,0,0\n20,20,0\n20\n");
}

fn objects(a: &App) -> usize {
    a.scene.doc.objects.len()
}

/// Options > Keyboard: record a shortcut, press OK, start again: it runs, the menu shows
/// it, and the keys it had before do nothing.
#[test]
fn a_recorded_shortcut_runs_and_is_there_after_a_restart() {
    let f = Folder::new("restart");
    let mut a = f.session();
    typed(&mut a, "Options\n");
    a.hud.encode(1280, 800, &mut super::tests::mono).unwrap();
    let Some(Dialog::Options(o)) = &a.hud.dialog else {
        panic!("the Options window is open");
    };
    let r = o.rect_of(OptionsHit::Keyboard).unwrap();
    let (x, y) = ((r[0] + r[2]) / 2.0, 800.0 - (r[1] + r[3]) / 2.0);
    a.press_with(x, y, false, false);
    a.release(x, y);
    typed(&mut a, "Ortho");
    part(&mut a, KeyboardHit::Row(0));
    part(&mut a, KeyboardHit::Record);
    hit(&mut a, "k", KeyCode::KeyK, CTRL);
    part(&mut a, KeyboardHit::Ok);
    assert!(a.hud.dialog.is_none());
    assert!(f.keymap().exists());

    for mut a in [a, f.session()] {
        let before = a.hud.flag("ortho");
        hit(&mut a, "k", KeyCode::KeyK, CTRL);
        assert_ne!(a.hud.flag("ortho"), before, "Ctrl+K runs Ortho");
        named(&mut a, NamedKey::F8, KeyCode::F8, NONE);
        assert_ne!(a.hud.flag("ortho"), before, "F8 is free");
        let keys = a.hud.chrome_state.accels.as_ref().unwrap();
        assert_eq!(keys["ortho"], "Ctrl+K");
    }
}

/// The presets switch while the app runs, and back.
#[test]
fn a_preset_works_at_once() {
    let f = Folder::new("preset");
    let mut a = f.session();
    assert!(!a.has_user_keymap());
    a.apply_keymap(Preset::BlenderLike.document().unwrap());
    boxes(&mut a);
    typed(&mut a, "SelAll\n");
    hit(&mut a, "h", KeyCode::KeyH, ALT);
    assert!(a.has_user_keymap());
    a.apply_keymap(Preset::NarwhalDefault.document().unwrap());
    assert!(!a.has_user_keymap(), "the built-in shortcuts again");
    assert!(a.hud.chrome_state.accels.is_none());
    let before = a.hud.flag("ortho");
    named(&mut a, NamedKey::F8, KeyCode::F8, NONE);
    assert_ne!(a.hud.flag("ortho"), before);
}

/// The host has every command the presets name.
#[test]
fn every_preset_names_commands_this_app_has() {
    let f = Folder::new("commands");
    let a = f.session();
    for p in Preset::ALL {
        let unknown = a.unknown_command(&p.document().unwrap());
        assert_eq!(unknown, None, "{}", p.name());
    }
}

/// A damaged file: named, kept, and the built-in shortcuts work. Saving a new keymap
/// keeps the damaged one under another name.
#[test]
fn a_damaged_file_is_named_and_kept() {
    let f = Folder::new("damaged");
    for (text, why) in [
        ("{ not json", "keymap.json is not used"),
        (
            r#"{"version":1,"name":"x","bindings":[{"context":"global","chord":"Ctrl+Nope","command":"Move"}]}"#,
            "Nope",
        ),
        (r#"{"version":99,"name":"x","bindings":[]}"#, "99"),
    ] {
        std::fs::write(f.keymap(), text).unwrap();
        let mut a = f.session();
        assert!(last(&a).contains(why), "{}", last(&a));
        assert_eq!(std::fs::read_to_string(f.keymap()).unwrap(), text);
        let before = a.hud.flag("ortho");
        named(&mut a, NamedKey::F8, KeyCode::F8, NONE);
        assert_ne!(a.hud.flag("ortho"), before, "F8 still runs Ortho");
        a.apply_keymap(Preset::BlenderLike.document().unwrap());
        let aside = f.0.join("keymap.json.unreadable");
        assert_eq!(std::fs::read_to_string(aside).unwrap(), text);
        assert!(KeymapDocument::from_json(&std::fs::read_to_string(f.keymap()).unwrap()).is_ok());
    }
}

/// While the line holds text, its own keys stay its own; other shortcuts still run.
#[test]
fn a_shortcut_never_takes_a_key_from_typed_text() {
    let f = Folder::new("typing");
    let mut a = f.with(&[
        (Context::Global, "Shift+L", "SelAll"),
        (Context::Global, "Home", "SelAll"),
        (Context::Global, "Primary+K", "Ortho"),
    ]);
    boxes(&mut a);
    typed(&mut a, "\u{1b}abc");
    let mut p = Press::new(Key::Character("L".into()), KeyCode::KeyL);
    p.mods = ModifiersState::SHIFT;
    p.text = Some("L".into());
    press(&mut a, &p);
    assert_eq!(a.hud.cmd.text(), "abcL");
    named(&mut a, NamedKey::Home, KeyCode::Home, NONE);
    assert!(a.scene.selected.is_empty());
    let before = a.hud.flag("ortho");
    hit(&mut a, "k", KeyCode::KeyK, CTRL);
    assert_ne!(a.hud.flag("ortho"), before);
    assert_eq!(a.hud.cmd.text(), "abcL");
    named(&mut a, NamedKey::End, KeyCode::End, NONE);
    for _ in 0..4 {
        named(&mut a, NamedKey::Backspace, KeyCode::Backspace, NONE);
    }
    assert_eq!(a.hud.cmd.text(), "");
    press(&mut a, &p);
    assert_eq!(a.scene.selected.len(), 1, "on an empty line Shift+L runs");
    assert_eq!(a.hud.cmd.text(), "");
}

/// The three contexts: a "During a command" shortcut runs only in one, a "No command
/// running" one only outside, and the narrower one wins over "Always".
#[test]
fn the_contexts_decide_which_shortcut_runs() {
    let f = Folder::new("contexts");
    let mut a = f.with(&[]);
    let mut k = Preset::NarwhalDefault.document().unwrap();
    for (context, command) in [
        (Context::Global, "Ortho"),
        (Context::Viewport, "Planar"),
        (Context::ActiveCommand, "Gumball"),
        // A second one with the same keys and context never runs.
        (Context::ActiveCommand, "Snap"),
    ] {
        let keys = KeyChord::parse("Primary+K").unwrap();
        k.bindings.push(Binding::new(context, keys, command));
    }
    a.apply_keymap(k);
    let snap = a.hud.flag("grid_snap");
    let flags = |a: &App| ["ortho", "planar", "gumball"].map(|n| a.hud.flag(n));
    let start = flags(&a);
    hit(&mut a, "k", KeyCode::KeyK, CTRL);
    assert_eq!(flags(&a), [start[0], !start[1], start[2]]);
    typed(&mut a, "Line\n");
    hit(&mut a, "k", KeyCode::KeyK, CTRL);
    assert_eq!(flags(&a), [start[0], !start[1], !start[2]]);
    assert_eq!(a.hud.flag("grid_snap"), snap);
}

/// Undo on other keys undoes; the keys it had do nothing any more.
#[test]
fn undo_moves_to_other_keys() {
    let f = Folder::new("undo");
    let mut a = f.with(&[(Context::Global, "Alt+Z", "Undo")]);
    let mut k = a.keymap.clone().unwrap();
    let old = KeyChord::parse("Primary+Z").unwrap();
    k.bindings.retain(|b| b.chord != old);
    a.apply_keymap(k);
    boxes(&mut a);
    let n = objects(&a);
    hit(&mut a, "z", KeyCode::KeyZ, CTRL);
    assert_eq!(objects(&a), n, "Ctrl+Z is free");
    hit(&mut a, "z", KeyCode::KeyZ, ALT);
    assert_eq!(objects(&a), n - 1, "Alt+Z undoes the box");
}

/// Import shows a file in the window and uses it only after OK; a wrong one changes
/// nothing and says why. Export writes a file that imports again.
#[test]
fn import_and_export() {
    let f = Folder::new("files");
    let mut a = f.session();
    let file = f.0.join("mine.json");
    let given = file.clone();
    a.chooser = Some(Box::new(move |_| Some(given.clone())));
    a.keyboard_open();
    part(&mut a, KeyboardHit::Preset(Preset::BlenderLike));
    part(&mut a, KeyboardHit::Export);
    let wanted = Preset::BlenderLike.document().unwrap();
    let written = std::fs::read_to_string(&file).unwrap();
    assert_eq!(KeymapDocument::from_json(&written).unwrap(), wanted);

    part(&mut a, KeyboardHit::Preset(Preset::NarwhalDefault));
    part(&mut a, KeyboardHit::Import);
    assert!(!a.has_user_keymap(), "not used before OK");
    part(&mut a, KeyboardHit::Ok);
    assert_eq!(a.keymap.as_ref().unwrap().bindings, wanted.bindings);

    let unknown = written.replacen("\"Move\"", "\"NoSuchCommand\"", 1);
    assert_ne!(unknown, written);
    std::fs::write(&file, unknown).unwrap();
    a.keyboard_open();
    part(&mut a, KeyboardHit::Import);
    let Some(Dialog::Keyboard(k)) = &a.hud.dialog else {
        panic!("still open");
    };
    assert!(k.message.contains("NoSuchCommand"), "{}", k.message);
    assert_eq!(k.keymap().bindings, wanted.bindings);
}

/// #1764: Backspace (the Mac "delete" key) deletes the selection as one Undo step, with
/// the built-in shortcuts and with a user keymap (MEASURED help commands/delete.htm:
/// "Press Delete or Backspace").
fn backspace(a: &mut App) {
    let mut p = Press::new(Key::Named(NamedKey::Backspace), KeyCode::Backspace);
    p.text = Some("\u{8}".into());
    press(a, &p);
}

fn one_selected_curve(a: &mut App) -> usize {
    typed(a, "Polyline\n0,0,0\n1,0,0\n1,1,0\n\n");
    assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
    a.scene.selected = vec![0];
    a.sync();
    a.history
        .authority
        .as_ref()
        .map_or(0, |h| h.doc.undo_count())
}

#[test]
fn backspace_deletes_the_selection_as_one_undo_step() {
    let f = Folder::new("bksp-user");
    for mut a in [crate::keys::tests::chrome_app(), f.with(&[])] {
        let n = one_selected_curve(&mut a);
        backspace(&mut a);
        assert!(
            a.scene.doc.objects.is_empty(),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let h = a.history.authority.as_ref().expect("an undo authority");
        assert_eq!(h.doc.undo_count(), n + 1, "one Undo step");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "Undo restores it");
    }
}

#[test]
fn backspace_edits_command_line_text_instead_of_deleting() {
    let f = Folder::new("bksp-line");
    for mut a in [crate::keys::tests::chrome_app(), f.with(&[])] {
        one_selected_curve(&mut a);
        hit(&mut a, "a", KeyCode::KeyA, NONE);
        hit(&mut a, "b", KeyCode::KeyB, NONE);
        backspace(&mut a);
        assert_eq!(a.hud.cmd.text(), "a");
        assert_eq!(a.scene.doc.objects.len(), 1, "the selection stays");
    }
}

#[test]
fn backspace_in_a_text_field_leaves_the_selection() {
    let f = Folder::new("bksp-field");
    for mut a in [crate::keys::tests::chrome_app(), f.with(&[])] {
        one_selected_curve(&mut a);
        a.hud.chrome_state.dock_tab = narwhal_host_chrome::DockTab::BugReport;
        a.hud.chrome_state.report.focused = true;
        hit(&mut a, "x", KeyCode::KeyX, NONE);
        hit(&mut a, "y", KeyCode::KeyY, NONE);
        backspace(&mut a);
        assert_eq!(a.hud.chrome_state.report.text, "x");
        assert_eq!(a.scene.doc.objects.len(), 1, "the selection stays");
    }
}
