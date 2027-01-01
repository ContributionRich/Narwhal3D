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

/// Owner bug 2026-12-31: with a curve's control points on and ONE point click-picked,
/// Delete or Backspace deleted the whole curve. MEASURED (vendor/rhino-help
/// removecontrolpoint.htm: "You can also select an existing control points and press
/// Delete"; pointson.htm: "they can be selected and deleted"): only the picked point
/// goes, the curve stays with one control point fewer, and one Undo gives it back.
#[test]
fn delete_or_backspace_on_a_picked_control_point_removes_only_that_point() {
    assert!(
        narwhal_host_document::opennurbs_available(),
        "this test must not skip"
    );
    let backspace = Press::new(WKey::Named(NamedKey::Backspace), KeyCode::Backspace);
    let mut presses = delete_variants();
    presses.push(("Backspace", backspace));
    for (what, p) in presses {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Polyline\n0,0,0\n2,2,0\n4,0,0\n6,2,0\n8,0,0\n\n");
        let before = a.scene.doc.objects[0].geometry.clone();
        a.scene.selected = vec![0];
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear();
        a.sync();
        let id = a.scene.doc.objects[0].id;
        let cam = a.scene.views[0].camera;
        let (x, y) = snap::project(&cam, [6.0, 2.0, 0.0]).unwrap();
        a.click(x, y);
        assert_eq!(
            a.sel_points,
            [(id, 3)],
            "{what}: the grip is picked ({:?})",
            last(&a)
        );
        // The owner's state: the curve itself is selected too (its automatic grips).
        a.scene.selected = vec![0];
        a.sync();
        keys::press(&mut a, &p);
        assert_eq!(
            a.scene.doc.objects.len(),
            1,
            "{what}: the curve was deleted"
        );
        let xs: Vec<f64> = match &a.scene.doc.objects[0].geometry {
            Geometry::Curve(c) => c.cvs.chunks(4).map(|q| q[0]).collect(),
            g => panic!("{what}: not a curve: {g:?}"),
        };
        assert_eq!(xs, [0., 2., 4., 8.], "{what}: only the picked point goes");
        assert!(
            a.sel_points.is_empty(),
            "{what}: the old point numbers are dropped"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{what}");
        assert_eq!(
            a.scene.doc.objects[0].geometry, before,
            "{what}: one Undo step"
        );
    }
}

/// With no control point picked, Delete on a curve whose points are on still deletes
/// the curve (the object is selected).
#[test]
fn delete_with_points_on_but_none_picked_deletes_the_curve() {
    let mut a = four_views();
    typed(&mut a, "Polyline\n0,0,0\n2,2,0\n4,0,0\n\n");
    a.scene.selected = vec![0];
    typed(&mut a, "PointsOn\n");
    assert!(a.sel_points.is_empty());
    let p = Press::new(WKey::Named(NamedKey::Delete), KeyCode::Delete);
    keys::press(&mut a, &p);
    assert!(a.scene.doc.objects.is_empty(), "{:?}", last(&a));
}
