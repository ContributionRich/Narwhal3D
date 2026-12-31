// SPDX-License-Identifier: GPL-3.0-or-later
//! The Delete key, through the window's real key path (`keys::press`): every way the
//! key can arrive deletes a click-selected point, curve or box; the keypad's key with
//! NumLock on stays a typed ".". The ⌫ key (MacBook's delete key, Windows' Backspace,
//! named Backspace by winit on both) deletes the selection too (#1764).
use super::tests::{four_views, last, typed};
use super::*;
use crate::keys::{self, Press};
use winit::keyboard::{Key as WKey, KeyCode, NamedKey, NativeKey};

/// The ways one Delete press reaches the window (logical key, physical code).
fn delete_variants() -> Vec<(&'static str, Press)> {
    vec![
        (
            "Delete key",
            Press::new(WKey::Named(NamedKey::Delete), KeyCode::Delete),
        ),
        (
            // KP_Delete, NumLock off: winit names it Delete on the keypad's code.
            "keypad Delete",
            Press::new(WKey::Named(NamedKey::Delete), KeyCode::NumpadDecimal),
        ),
        (
            "unnamed by the layout",
            Press::new(WKey::Unidentified(NativeKey::Unidentified), KeyCode::Delete),
        ),
        (
            "keypad key unnamed by the layout",
            Press::new(
                WKey::Unidentified(NativeKey::Unidentified),
                KeyCode::NumpadDecimal,
            ),
        ),
        (
            "dead key on Delete",
            Press::new(WKey::Dead(None), KeyCode::Delete),
        ),
        (
            // X11 reports Delete's text as DEL (0x7f): it is not typed.
            "Delete with its DEL text",
            Press {
                text: Some("\u{7f}".into()),
                ..Press::new(WKey::Named(NamedKey::Delete), KeyCode::Delete)
            },
        ),
    ]
}

/// A fresh four-view app holding one `kind` object, click-selected in Top.
fn with_selected(kind: &str) -> App {
    let mut a = four_views();
    a.scene.active = 0;
    let (make, at): (&str, P3) = match kind {
        "point" => ("Point\n1,2,0\n", [1.0, 2.0, 0.0]),
        "curve" => ("Line\n0,0,0\n4,0,0\n", [2.0, 0.0, 0.0]),
        _ => ("Box\n0,0,0\n4,4,0\n4\n", [4.0, 2.0, 4.0]),
    };
    typed(&mut a, make);
    assert_eq!(a.scene.doc.objects.len(), 1, "{kind}: {:?}", last(&a));
    a.scene.selected.clear();
    a.sync();
    let cam = a.scene.views[0].camera;
    let (x, y) = snap::project(&cam, at).unwrap();
    a.cursor(x, y);
    a.press_with(x, y, false, false);
    a.release(x, y);
    assert_eq!(a.scene.selected, vec![0], "{kind} is click-selected");
    a
}

#[test]
fn every_delete_key_variant_deletes_a_click_selected_point_curve_and_box() {
    for kind in ["point", "curve", "box"] {
        for (what, p) in delete_variants() {
            let mut a = with_selected(kind);
            let (_, handler) = keys::press(&mut a, &p);
            assert_eq!(handler, "shortcut DEL", "{kind}, {what}");
            assert!(
                a.scene.doc.objects.is_empty(),
                "{kind}, {what}: not deleted ({:?})",
                last(&a)
            );
            assert!(a.scene.selected.is_empty(), "{kind}, {what}");
        }
    }
}

#[test]
fn keypad_period_with_numlock_on_is_typed_not_a_delete() {
    let mut a = with_selected("box");
    let p = Press {
        text: Some(".".into()),
        ..Press::new(WKey::Character(".".into()), KeyCode::NumpadDecimal)
    };
    let (_, handler) = keys::press(&mut a, &p);
    assert!(handler.starts_with("app.key"), "{handler}");
    assert_eq!(a.scene.doc.objects.len(), 1);
    assert_eq!(a.hud.cmd.text(), ".");
    // The same keypad code with text is a character even if the layout leaves it
    // unnamed.
    let mut a = with_selected("box");
    let p = Press {
        text: Some(".".into()),
        ..Press::new(
            WKey::Unidentified(NativeKey::Unidentified),
            KeyCode::NumpadDecimal,
        )
    };
    keys::press(&mut a, &p);
    assert_eq!(a.scene.doc.objects.len(), 1);
}

/// Delete with a modifier held is not the bare Delete shortcut, and a repeat of the
/// key still deletes.
#[test]
fn delete_with_shift_held_or_repeating() {
    let mut a = with_selected("curve");
    let p = Press {
        repeat: true,
        ..Press::new(WKey::Named(NamedKey::Delete), KeyCode::Delete)
    };
    keys::press(&mut a, &p);
    assert!(a.scene.doc.objects.is_empty(), "a repeating Delete deletes");
    let mut a = with_selected("curve");
    let p = Press {
        mods: winit::keyboard::ModifiersState::CONTROL,
        ..Press::new(WKey::Named(NamedKey::Delete), KeyCode::Delete)
    };
    keys::press(&mut a, &p);
    assert_eq!(a.scene.doc.objects.len(), 1, "Ctrl+Delete is not Delete");
}

/// The ways the ⌫ key reaches the window: winit names it Backspace at the Backspace
/// code on macOS and Windows alike (its text is DEL 0x7f on macOS, BS 0x8 elsewhere).
fn backspace_variants() -> Vec<(&'static str, Press)> {
    vec![
        (
            "Backspace key",
            Press::new(WKey::Named(NamedKey::Backspace), KeyCode::Backspace),
        ),
        (
            "Backspace with its macOS DEL text",
            Press {
                text: Some("\u{7f}".into()),
                ..Press::new(WKey::Named(NamedKey::Backspace), KeyCode::Backspace)
            },
        ),
        (
            "unnamed by the layout",
            Press::new(
                WKey::Unidentified(NativeKey::Unidentified),
                KeyCode::Backspace,
            ),
        ),
    ]
}

/// #1764: ⌫ is the delete key on a MacBook (and the top-right key on Windows), but
/// winit names it Backspace, so it used to trim the empty command line — nothing —
/// even with a selection. On an empty, idle line it now deletes like Delete.
#[test]
fn backspace_key_deletes_a_click_selected_point_curve_and_box() {
    for kind in ["point", "curve", "box"] {
        for (what, p) in backspace_variants() {
            let mut a = with_selected(kind);
            let (_, handler) = keys::press(&mut a, &p);
            assert_eq!(handler, "shortcut DEL", "{kind}, {what}");
            assert!(
                a.scene.doc.objects.is_empty(),
                "{kind}, {what}: not deleted ({:?})",
                last(&a)
            );
            assert!(a.scene.selected.is_empty(), "{kind}, {what}");
        }
    }
}

/// ⌫ still edits text: with text on the command line it trims the line (the selection
/// stays), with nothing selected on an empty line it does nothing (it does not start
/// Delete asking for objects), and Ctrl+⌫ is not Delete.
#[test]
fn backspace_with_text_or_no_selection_does_not_delete() {
    let p = Press::new(WKey::Named(NamedKey::Backspace), KeyCode::Backspace);
    let mut a = with_selected("box");
    a.hud.cmd.paste("ab");
    keys::press(&mut a, &p);
    assert_eq!(a.hud.cmd.text(), "a", "⌫ trims the line's text");
    assert_eq!(a.scene.doc.objects.len(), 1, "and keeps the object");
    let mut a = with_selected("box");
    a.scene.selected.clear();
    a.sync();
    keys::press(&mut a, &p);
    assert_eq!(a.scene.doc.objects.len(), 1);
    assert_eq!(a.prompt(), "Command:", "⌫ alone starts no Delete prompt");
    let mut a = with_selected("box");
    keys::press(
        &mut a,
        &Press {
            mods: winit::keyboard::ModifiersState::CONTROL,
            ..p.clone()
        },
    );
    assert_eq!(a.scene.doc.objects.len(), 1, "Ctrl+⌫ is not Delete");
}

/// ⌫ in a focused dock text field edits the field, never the document behind it.
#[test]
fn backspace_in_a_focused_text_field_edits_the_field_not_the_document() {
    use narwhal_host_chrome::DockTab;
    let mut a = with_selected("box");
    a.hud.chrome_state.dock_tab = DockTab::BugReport;
    a.hud.chrome_state.report.focused = true;
    a.hud.chrome_state.report.text = "xy".into();
    a.hud.chrome_state.report.caret = 2;
    keys::press(
        &mut a,
        &Press::new(WKey::Named(NamedKey::Backspace), KeyCode::Backspace),
    );
    assert_eq!(a.hud.chrome_state.report.text, "x");
    assert_eq!(a.scene.doc.objects.len(), 1);
}

/// The welcome window held the keyboard; the host takes it back the moment the
/// welcome publishes a request or closes (`take_keyboard`).
#[test]
fn welcome_request_or_close_asks_for_the_keyboard() {
    let dir = std::env::temp_dir().join(format!("nw-welcome-keys-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("welcome.request");
    let mut w = WelcomeChannel::new(path.clone(), "Millimeters");
    assert_eq!(w.poll_keyboard(), (None, false), "nothing yet");
    std::fs::write(&path, "new\nMillimeters\n").unwrap();
    let (lines, take) = w.poll_keyboard();
    assert_eq!(
        lines.as_deref(),
        Some(&["new".to_string(), "Millimeters".into()][..])
    );
    assert!(take, "a request hides the welcome");
    assert_eq!(w.poll_keyboard(), (None, false));
    std::fs::write(path.with_extension("closed"), b"").unwrap();
    assert_eq!(w.poll_keyboard(), (None, true), "the welcome closed");
    assert_eq!(w.poll_keyboard(), (None, false), "only once");
    let _ = std::fs::remove_dir_all(&dir);
}

fn press_key(
    a: &mut App,
    logical: WKey,
    code: KeyCode,
    mods: winit::keyboard::ModifiersState,
    text: Option<&str>,
) {
    let p = Press {
        text: text.map(str::to_owned),
        mods,
        ..Press::new(logical, code)
    };
    keys::press(a, &p);
}

/// QA run8 keys/during_command 03-06, MEASURED today (console.today.txt): F10 with nothing
/// selected starts PointsOn; the Delete key and a display chord each start their command
/// in place of the running one, silently (today's keymap runs `narwhal.run_command`,
/// whose controller START replaces the active command with no "cancelled" line). The
/// display chord then finishes, so typed "40,10,0" is an unknown command.
#[test]
fn shortcuts_replace_a_running_command_like_todays_keymap() {
    use winit::keyboard::ModifiersState as M;
    let mut a = four_views();
    a.scene.active = 0;
    typed(&mut a, "Box\n0,0,0\n20,20,0\n20\n");
    typed(&mut a, "Polyline\n30,0,0\n40,0,0\n");
    press_key(
        &mut a,
        WKey::Character("z".into()),
        KeyCode::KeyZ,
        M::CONTROL,
        Some("z"),
    );
    // Ctrl+Z cancelling Polyline is issue #1252's contract, not today's refusal.
    typed(&mut a, "\u{1b}");
    press_key(
        &mut a,
        WKey::Named(NamedKey::F10),
        KeyCode::F10,
        M::empty(),
        None,
    );
    press_key(
        &mut a,
        WKey::Named(NamedKey::Delete),
        KeyCode::Delete,
        M::empty(),
        None,
    );
    assert_eq!(last(&a), "Delete: Delete selected objects.");
    press_key(
        &mut a,
        WKey::Character("w".into()),
        KeyCode::KeyW,
        M::CONTROL | M::ALT,
        None,
    );
    let t = a.hud.cmd.transcript();
    let from = t.iter().rposition(|l| l.starts_with("Delete:")).unwrap();
    assert!(
        !t[from..]
            .iter()
            .any(|l| l.contains("cancelled") || l.contains("finish or cancel")),
        "{t:?}"
    );
    assert_eq!(last(&a), "Top: Wireframe", "{t:?}");
    typed(&mut a, "40,10,0\n");
    assert_eq!(last(&a), "Unknown command: '40,10,0'  (type Help)");
    assert_eq!(a.scene.doc.objects.len(), 1);
}

/// QA run8 keys/during_command 06, MEASURED today: after the Ctrl+Alt+W chord
/// (`SetDisplayMode Wireframe`), Space repeats the command by NAME (command_core REPEAT
/// carries the name), so SetDisplayMode starts and asks for its mode (natively: not implemented yet).
#[test]
fn space_after_a_display_chord_repeats_the_command_name() {
    use winit::keyboard::ModifiersState as M;
    let mut a = four_views();
    a.scene.active = 0;
    press_key(
        &mut a,
        WKey::Character("w".into()),
        KeyCode::KeyW,
        M::CONTROL | M::ALT,
        None,
    );
    assert_eq!(last(&a), "Top: Wireframe");
    press_key(
        &mut a,
        WKey::Named(NamedKey::Space),
        KeyCode::Space,
        M::empty(),
        Some(" "),
    );
    // The bare command's Mode prompt is not implemented natively yet and says so.
    let t = a.hud.cmd.transcript();
    assert_eq!(
        t.iter().filter(|l| *l == "Top: Wireframe").count(),
        1,
        "{t:?}"
    );
    assert!(last(&a).starts_with("SetDisplayMode: type"), "{t:?}");
}
