// SPDX-License-Identifier: GPL-3.0-or-later
//! ViewportProperties (#99), typed and in its window.
use super::dialogs::Purpose;
use super::tests::{four_views, last, typed};
use super::App;
use crate::camera::{Camera, MOD_SHIFT};
use crate::tess::P3;
use narwhal_host_chrome::content::MenuRow;
use narwhal_host_chrome::panels::viewport_dialog::{Spot, ViewportDialog};
use narwhal_host_chrome::{Dialog, DialogInput};
use narwhal_ui_core::routing::Key;

fn near(a: P3, b: P3) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() < 1e-9)
}

fn view(a: &App, name: &str) -> usize {
    (a.scene.views.iter().position(|v| v.name == name)).unwrap()
}

/// Four viewports with `name` active.
fn app(name: &str) -> App {
    let mut a = four_views();
    a.scene.active = view(&a, name);
    a
}

fn cam(a: &App) -> Camera {
    a.scene.views[a.scene.active].camera
}

fn steps(a: &App) -> usize {
    a.history.authority.as_ref().unwrap().doc.undo_count()
}

fn said(a: &App, text: &str) -> bool {
    a.hud.cmd.transcript().iter().any(|l| l == text)
}

/// The camera stands where it is put and looks at the target, upright; the lens is the one
/// typed. The other viewports stay, there is no Undo step, and UndoView takes all of it back.
#[test]
fn the_view_is_the_one_that_was_typed() {
    let mut a = app("Perspective");
    typed(&mut a, "Line\n0,0,0\n4,2,0\n");
    let k = a.scene.active;
    let (before, n) = (
        a.scene.views.iter().map(|v| v.camera).collect::<Vec<_>>(),
        steps(&a),
    );
    typed(
        &mut a,
        "-ViewportProperties LensLength=35 CameraLocation=10,-20,30 TargetLocation=1,2,3\n",
    );
    assert!(
        last(&a).contains("CameraLocation=10,-20,30  TargetLocation=1,2,3"),
        "{}",
        last(&a)
    );
    assert_eq!(cam(&a), before[k], "nothing before Enter");
    typed(&mut a, "\n");
    assert_eq!(
        last(&a),
        "ViewportProperties: Perspective, lens 35 mm, camera 10,-20,30, target 1,2,3"
    );
    let c = cam(&a);
    assert!(near(c.eye(), [10.0, -20.0, 30.0]), "{:?}", c.eye());
    assert_eq!(
        (c.target, c.lens, c.parallel),
        ([1.0, 2.0, 3.0], 35.0, false)
    );
    // In the middle of the viewport is the target; world Z points up on the screen.
    let [right, up, _] = c.view_axes();
    assert!(right[2].abs() < 1e-12 && up[2] > 0.0, "{right:?} {up:?}");
    let len = (81.0f64 + 484.0 + 729.0).sqrt();
    assert!(near(c.forward(), [-9.0 / len, 22.0 / len, -27.0 / len]));
    for (i, v) in a.scene.views.iter().enumerate() {
        assert!(i == k || v.camera == before[i], "viewport {i}");
    }
    assert_eq!(steps(&a), n);
    typed(&mut a, "UndoView\n");
    assert_eq!(cam(&a), before[k]);
}

/// What was not changed stays exactly as it is, also the turn of a view that is not upright.
#[test]
fn what_is_not_changed_stays_exact() {
    let mut a = app("Perspective");
    {
        let c = a.scene.camera_mut();
        c.target = [1.0 / 3.0, 2.0 / 7.0, 1e-7];
        c.tilt(25.0);
    }
    let was = cam(&a);
    typed(&mut a, "-ViewportProperties LensLength=80\n\n");
    assert_eq!(cam(&a), Camera { lens: 80.0, ..was });
    // One coordinate of the target: the camera and the two others stay.
    typed(&mut a, "-ViewportProperties\n\n");
    assert_eq!(last(&a), "ViewportProperties: view unchanged");
    // Twice as far away in the same direction: the tilt stays.
    let (e, t) = (was.eye(), was.target);
    let far = [0, 1, 2].map(|k| format!("{:?}", t[k] + 2.0 * (e[k] - t[k])));
    typed(
        &mut a,
        &format!("-ViewportProperties CameraLocation={}\n\n", far.join(",")),
    );
    let c = cam(&a);
    assert_eq!((c.rotation, c.target), (was.rotation, was.target));
    assert!((c.distance / was.distance - 2.0).abs() < 1e-12);
}

/// A view can look straight down. Top keeps its turn when it only moves, and a perspective
/// view turns there the shortest way, and back to upright from there.
#[test]
fn straight_down_is_a_view_too() {
    let mut a = app("Top");
    let was = cam(&a);
    typed(
        &mut a,
        "-ViewportProperties CameraLocation=5,6,70 TargetLocation=5,6,0\n\n",
    );
    let c = cam(&a);
    assert_eq!(
        (c.rotation, c.target, c.distance),
        (was.rotation, [5.0, 6.0, 0.0], 70.0)
    );
    assert!(c.parallel);
    // A parallel view that turns there stays parallel.
    let mut a = app("Front");
    typed(
        &mut a,
        "-ViewportProperties CameraLocation=0,0,50 TargetLocation=0,0,0\n\n",
    );
    let c = cam(&a);
    assert!(c.parallel && near(c.forward(), [0.0, 0.0, -1.0]));
    for (down, z) in [("0,0,50", -1.0), ("0,0,-50", 1.0)] {
        let mut a = app("Perspective");
        typed(
            &mut a,
            &format!("-ViewportProperties CameraLocation={down} TargetLocation=0,0,0\n\n"),
        );
        let c = cam(&a);
        assert!(near(c.forward(), [0.0, 0.0, z]), "{:?}", c.forward());
        assert!(near(c.eye(), [0.0, 0.0, -50.0 * z]));
        assert_eq!((c.target, c.parallel), ([0.0; 3], false));
        typed(&mut a, "-ViewportProperties CameraLocation=0,-9,0\n\n");
        let [right, up, _] = cam(&a).view_axes();
        assert!(
            near(right, [1.0, 0.0, 0.0]) && near(up, [0.0, 0.0, 1.0]),
            "{right:?} {up:?}"
        );
    }
}

/// Parallel and perspective; the lens is offered for a perspective view only.
#[test]
fn the_projection_changes_and_a_parallel_view_has_no_lens() {
    let mut a = app("Top");
    let was = cam(&a);
    typed(&mut a, "-ViewportProperties\n");
    assert!(
        last(&a).contains("( Projection=Parallel  CameraLocation="),
        "{}",
        last(&a)
    );
    typed(&mut a, "LensLength=35\n");
    assert!(said(
        &a,
        "ViewportProperties: the lens length applies to perspective views only"
    ));
    typed(&mut a, "Projection\n");
    assert!(
        last(&a).contains("( Projection=Perspective  LensLength="),
        "{}",
        last(&a)
    );
    typed(&mut a, "LensLength\n35\n\n");
    assert_eq!(
        cam(&a),
        Camera {
            parallel: false,
            lens: 35.0,
            ..was
        }
    );
    typed(&mut a, "-ViewportProperties Projection=Parallel\n\n");
    assert_eq!(cam(&a), Camera { lens: 35.0, ..was });
    assert!(!last(&a).contains("lens"), "{}", last(&a));
}

/// What is no view is refused by name, the question stays, and Esc leaves the view alone.
#[test]
fn what_is_no_view_is_refused_by_name() {
    let mut a = app("Perspective");
    let was = cam(&a);
    for (words, why) in [
        (
            "CameraLocation=1,2,3 TargetLocation=1,2,3",
            "the camera and the target must be two different places",
        ),
        (
            "LensLength=0.5",
            "the lens length must be from 1 to 10000 mm",
        ),
        (
            "LensLength=20000",
            "the lens length must be from 1 to 10000 mm",
        ),
    ] {
        typed(&mut a, &format!("-ViewportProperties {words}\n\n"));
        let t = a.hud.cmd.transcript();
        assert_eq!(t[t.len() - 2], format!("ViewportProperties: {why}"));
        assert!(a.vpc.is_some(), "{words}: asks again");
        a.vpc_cancel();
        assert_eq!(last(&a), "ViewportProperties cancelled");
        assert_eq!(cam(&a), was);
    }
    for (word, why) in [
        ("LensLength=abc", "type the lens length in mm"),
        (
            "CameraLocation=1,2",
            "type the place as X,Y,Z in world coordinates",
        ),
        (
            "TargetLocation=1,2,inf",
            "type the place as X,Y,Z in world coordinates",
        ),
        (
            "Projection=Fisheye",
            "Projection must be Parallel or Perspective",
        ),
        ("Title=Plan", "unknown option 'Title'"),
    ] {
        typed(&mut a, &format!("-ViewportProperties {word}\n"));
        let t = a.hud.cmd.transcript();
        let answer = t[t.len() - 2].clone();
        assert_eq!(answer, format!("ViewportProperties: {why}"), "{word}");
        a.vpc_cancel();
        assert_eq!(cam(&a), was);
    }
}

/// The app with its window parts, `name` active.
fn window(name: &str) -> App {
    let mut a = app(name);
    a.resize(1280, 800);
    a.enable_chrome().unwrap();
    a
}

fn dialog(a: &App) -> &ViewportDialog {
    match a.hud.dialog.as_ref() {
        Some(Dialog::Viewport(d)) => d,
        _ => panic!("no Viewport Properties window: {}", last(a)),
    }
}

fn click(a: &mut App, name: &str) {
    let mut wide = |t: &str, _: f64| t.chars().count() as f64 * 7.0;
    a.hud.encode(a.width, a.height, &mut wide).unwrap();
    let (x, y) = dialog(a).point(name, a.height as f64).unwrap();
    a.dialog_input(DialogInput::Down { x, y });
    a.dialog_input(DialogInput::Up { x, y });
}

fn write(a: &mut App, text: &str) {
    for c in text.chars() {
        a.dialog_key(Key::Other, 0, &c.to_string());
    }
}

/// The window shows the view; the values typed there are set together by OK, and what was
/// not typed stays exact.
#[test]
fn the_window_shows_and_sets_the_view() {
    let mut a = window("Perspective");
    a.scene.camera_mut().target = [1.0 / 3.0, 2.0, 3.0];
    let (was, n) = (cam(&a), steps(&a));
    typed(&mut a, "ViewportProperties\n");
    let d = dialog(&a);
    assert!(
        d.about.starts_with("Perspective, ") && d.about.ends_with(" pixels"),
        "{}",
        d.about
    );
    assert_eq!((d.parallel, d.text(4), d.text(5)), (false, "0.333333", "2"));
    assert_eq!(a.dialog_purpose, Some(Purpose::Viewport(a.scene.active)));
    click(&mut a, "Lens length");
    write(&mut a, "3x5");
    assert_eq!(dialog(&a).text(0), "35");
    click(&mut a, "Target Z");
    write(&mut a, "-4");
    assert_eq!(cam(&a), was, "nothing before OK");
    click(&mut a, "OK");
    assert!(!a.dialog_open());
    let c = cam(&a);
    assert_eq!((c.target, c.lens), ([1.0 / 3.0, 2.0, -4.0], 35.0));
    assert!(near(c.eye(), was.eye()), "the camera stays");
    assert_eq!(steps(&a), n);

    // The projection, and Cancel.
    let was = cam(&a);
    typed(&mut a, "ViewportProperties\n");
    click(&mut a, "Parallel");
    click(&mut a, "Cancel");
    assert_eq!((cam(&a), a.dialog_open()), (was, false));
    assert_eq!(last(&a), "ViewportProperties: cancelled");
    typed(&mut a, "ViewportProperties\n");
    click(&mut a, "Parallel");
    click(&mut a, "OK");
    assert_eq!(
        cam(&a),
        Camera {
            parallel: true,
            ..was
        }
    );
}

/// With a dash, or with text behind the command, the command line asks, also where there is
/// a window.
#[test]
fn a_dash_or_text_asks_on_the_command_line() {
    for line in ["-ViewportProperties", "ViewportProperties LensLength=35"] {
        let mut a = window("Perspective");
        typed(&mut a, &format!("{line}\n"));
        assert!(!a.dialog_open(), "{line}");
        assert!(
            last(&a).contains("Press Enter to apply ( Projection=Perspective"),
            "{line}"
        );
    }
}

/// Tab goes through the values and leaves out the lens of a parallel view. Backspace, Enter
/// and Esc do what they do elsewhere.
#[test]
fn the_window_works_from_the_keyboard() {
    let mut a = window("Top");
    let was = cam(&a);
    typed(&mut a, "ViewportProperties\n");
    assert_eq!(dialog(&a).focus(), Spot::Projection);
    a.dialog_key(Key::Tab, 0, "");
    assert_eq!(dialog(&a).focus(), Spot::Field(1), "no lens");
    a.dialog_key(Key::Tab, MOD_SHIFT, "");
    a.dialog_key(Key::Right, 0, "");
    assert!(!dialog(&a).parallel);
    a.dialog_key(Key::Tab, 0, "");
    assert_eq!(dialog(&a).focus(), Spot::Field(0));
    write(&mut a, "405");
    a.dialog_key(Key::BackSpace, 0, "");
    a.dialog_key(Key::Ret, 0, "");
    assert_eq!(
        cam(&a),
        Camera {
            parallel: false,
            lens: 40.0,
            ..was
        }
    );
    typed(&mut a, "ViewportProperties\n");
    a.dialog_key(Key::Tab, 0, "");
    write(&mut a, "7");
    a.dialog_key(Key::Esc, 0, "");
    assert_eq!((cam(&a).lens, a.dialog_open()), (40.0, false));
}

/// A wrong value keeps the window open and says why in it.
#[test]
fn the_window_says_what_is_wrong() {
    let mut a = window("Perspective");
    let was = cam(&a);
    typed(&mut a, "ViewportProperties\n");
    for (field, text, why) in [
        ("Camera Y", "1-2", "Camera Y must be a number"),
        (
            "Lens length",
            "0.5",
            "the lens length must be from 1 to 10000 mm",
        ),
    ] {
        let old = dialog(&a).clone();
        click(&mut a, field);
        write(&mut a, text);
        click(&mut a, "OK");
        assert_eq!(dialog(&a).error, why);
        assert_eq!(cam(&a), was);
        a.hud.dialog = Some(Dialog::Viewport(Box::new(old)));
    }
    for (axis, v) in ["1", "2", "3"].iter().enumerate() {
        for end in ["Camera", "Target"] {
            click(&mut a, &format!("{end} {}", ["X", "Y", "Z"][axis]));
            write(&mut a, v);
        }
    }
    click(&mut a, "OK");
    assert_eq!(
        dialog(&a).error,
        "the camera and the target must be two different places"
    );
    assert_eq!(cam(&a), was);
}

/// The View menu row, the title menu row, the toolbar button and the help line are there and
/// open it; a locked viewport refuses by name.
#[test]
fn it_is_in_the_menus_and_a_locked_viewport_refuses() {
    fn row(rows: &[MenuRow]) -> Option<bool> {
        rows.iter().find_map(|r| match r {
            MenuRow::Submenu { rows, .. } => row(rows),
            MenuRow::Item {
                command, enabled, ..
            } if command.as_deref() == Some("viewportproperties") => Some(*enabled),
            _ => None,
        })
    }
    assert!(crate::help_lines::help_line("ViewportProperties").is_some());
    let mut a = window("Front");
    let chrome = a.hud.chrome.as_ref().unwrap();
    let menu = chrome.menus().iter().find(|(t, _)| t == "View").unwrap();
    assert_eq!(row(&menu.1), Some(true));
    let buttons = chrome.toolbar_tabs().iter().flat_map(|(_, b)| b);
    let button: Vec<_> = buttons
        .filter(|b| b.command.as_deref() == Some("viewportproperties"))
        .collect();
    assert!(!button.is_empty() && button.iter().all(|b| b.available));
    a.run_chrome_command("viewportproperties");
    assert!(dialog(&a).about.starts_with("Front, "));
    a.dialog_key(Key::Esc, 0, "");

    let right = view(&a, "Right");
    let rows = super::viewmenu::ROWS.len() + super::viewmenu::TAIL.len();
    a.view_menu_pick(right, rows - 1, [0.0; 2]);
    assert!(dialog(&a).about.starts_with("Right, "));
    a.dialog_key(Key::Esc, 0, "");
    a.scene.views[right].locked = true;
    typed(&mut a, "ViewportProperties\n");
    assert!(!a.dialog_open());
    assert_eq!(
        last(&a),
        "ViewportProperties: the viewport Right is locked (LockViewport unlocks it)"
    );
}
