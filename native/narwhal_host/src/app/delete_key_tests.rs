// SPDX-License-Identifier: GPL-3.0-or-later
//! The Delete key, through the window's real key path (`keys::press`): every way the
//! key can arrive deletes a click-selected point, curve or box; the keypad's key with
//! NumLock on stays a typed ".".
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
