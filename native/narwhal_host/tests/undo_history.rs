// SPDX-License-Identifier: GPL-3.0-or-later
//! Issue 1252: real native authority and application paths, no second history.
#![cfg(all(has_opennurbs, feature = "exact"))]
use narwhal_host::{app::App, document::Document, render::Mode, Scene};
use narwhal_host_document as hd;
use narwhal_ui_core::routing::{Key, CTRL};
fn app() -> App {
    App::new(
        Scene::new(Document::default(), 640.0, 480.0),
        Mode::Shaded,
        480,
    )
}
fn doc(a: &App) -> &hd::Document {
    &a.history.authority.as_ref().unwrap().doc
}
fn snapshot(a: &App) -> (Vec<hd::Object>, Vec<hd::Layer>) {
    (
        doc(a).objects().cloned().collect(),
        doc(a).layers().to_vec(),
    )
}
fn edit(a: &mut App, text: &str) {
    let before = doc(a).undo_count();
    a.type_text(text);
    assert_eq!(
        doc(a).undo_count(),
        before + 1,
        "{text}: {:?}",
        a.hud.cmd.transcript()
    );
}

fn paint(a: &mut App) {
    a.hud
        .encode(1280, 800, &mut |s: &str, _: f64| {
            s.chars().count() as f64 * 8.0
        })
        .unwrap();
}
fn press(a: &mut App, t: narwhal_host_chrome::Target) {
    paint(a);
    let q = a
        .hud
        .chrome
        .as_ref()
        .unwrap()
        .frame()
        .rect_of(&t)
        .expect("actual chrome target");
    a.click((q[0] + q[2]) / 2.0, 800.0 - (q[1] + q[3]) / 2.0);
    paint(a);
}
fn has_toolbar_button(key: &str) -> bool {
    let mut a = app();
    a.enable_chrome().unwrap();
    let c = a.hud.chrome.as_ref().unwrap();
    let tabs = c.toolbar_tabs().iter().flat_map(|(_, b)| b.iter());
    let flyouts = c.flyouts().values().flatten();
    tabs.chain(flyouts)
        .any(|b| b.command.as_deref() == Some(key) || b.right_command.as_deref() == Some(key))
}
fn chrome_history(a: &mut App, key: &str, toolbar: bool) {
    use narwhal_host_chrome::{content::MenuRow, Input, PointerButton, Target};
    if toolbar {
        let (tab, i, right) = a
            .hud
            .chrome
            .as_ref()
            .unwrap()
            .toolbar_tabs()
            .iter()
            .find_map(|(tab, buttons)| {
                buttons.iter().enumerate().find_map(|(i, b)| {
                    if b.command.as_deref() == Some(key) {
                        Some((tab.clone(), i, false))
                    } else if b.right_command.as_deref() == Some(key) {
                        Some((tab.clone(), i, true))
                    } else {
                        None
                    }
                })
            })
            .expect("history toolbar button");
        press(a, Target::Category(tab));
        let q = a
            .hud
            .chrome
            .as_ref()
            .unwrap()
            .frame()
            .rect_of(&Target::Tool(i))
            .unwrap();
        a.chrome_input(Input::PointerDown {
            x: (q[0] + q[2]) / 2.0,
            y: 800.0 - (q[1] + q[3]) / 2.0,
            button: if right {
                PointerButton::Right
            } else {
                PointerButton::Left
            },
        })
        .unwrap();
        paint(a);
    } else {
        fn find(rows: &[MenuRow], key: &str) -> Option<Vec<usize>> {
            rows.iter().enumerate().find_map(|(i, r)| match r {
                MenuRow::Item {
                    command: Some(c),
                    enabled: true,
                    ..
                } if c == key => Some(vec![i]),
                MenuRow::Submenu {
                    rows,
                    enabled: true,
                    ..
                } => find(rows, key).map(|mut p| {
                    p.insert(0, i);
                    p
                }),
                _ => None,
            })
        }
        let (menu, path) = a
            .hud
            .chrome
            .as_ref()
            .unwrap()
            .menus()
            .iter()
            .enumerate()
            .find_map(|(i, (_, rows))| find(rows, key).map(|p| (i, p)))
            .expect("history menu row");
        press(a, Target::MenuTitle(menu));
        let mut prefix = vec![menu];
        for index in path {
            prefix.push(index);
            press(a, Target::MenuRow(prefix.clone()));
        }
    }
}

#[test]
fn twenty_mixed_edits_undo_to_empty_and_redo_exact_bytes() {
    let mut a = app();
    let initial = snapshot(&a);
    let mut states = vec![initial.clone()];
    for i in 0..4 {
        edit(&mut a, "Cylinder\n0,0,0\n5\n4\n");
        states.push(snapshot(&a));
        let bx = a.scene.doc.objects.last().unwrap().id_string();
        edit(&mut a, "Cylinder\n3,0,0\n2\n4\n");
        states.push(snapshot(&a));
        let cyl = a.scene.doc.objects.last().unwrap().id_string();
        edit(&mut a, &format!("BooleanDifference\n{bx}\n\n{cyl}\n\n"));
        states.push(snapshot(&a));
        let result = a.scene.doc.objects.last().unwrap().id_string();
        edit(&mut a, &format!("Move\n{result}\n\n0,0,0\n20,0,0\n"));
        states.push(snapshot(&a));
        let mut layer = doc(&a).layers()[0].clone();
        layer.name = format!("layer-{i}");
        let authority = a.history.authority.as_mut().unwrap();
        let mut tx = authority.doc.begin("Rename layer");
        tx.set_layer(layer).unwrap();
        assert!(tx.commit());
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.sync();
        states.push(snapshot(&a));
    }
    assert_eq!(doc(&a).undo_count(), 20);
    assert!(
        states.last().unwrap().0.iter().any(|o| o.master.is_some()),
        "real exact masters"
    );
    for k in (0..20).rev() {
        a.key(Key::Z, CTRL, "z");
        assert_eq!(snapshot(&a), states[k], "Undo {k}");
    }
    assert_eq!(snapshot(&a), initial);
    assert!(a.scene.doc.objects.is_empty());
    assert!(!doc(&a).can_undo());
    for (k, state) in states.iter().enumerate().skip(1) {
        a.key(Key::Y, CTRL, "y");
        assert_eq!(&snapshot(&a), state, "Redo {k}");
    }
}

#[test]
fn memory_budget_reports_purge_and_stops_at_a_valid_boundary() {
    let mut a = app();
    for _ in 0..5 {
        edit(&mut a, "Line\n0,0,0\n2,0,0\n");
    }
    let usage = doc(&a).history_usage();
    assert_eq!(usage.undo, 5);
    assert!(usage.retained_bytes > 0);
    a.history
        .authority
        .as_mut()
        .unwrap()
        .doc
        .set_undo_memory_budget(usage.retained_bytes / 2);
    let retained = doc(&a).history_usage();
    assert!(retained.undo > 0 && retained.undo < 5);
    assert!(retained.retained_bytes <= retained.budget_bytes);
    a.sync();
    assert!(a
        .hud
        .cmd
        .transcript()
        .iter()
        .any(|m| m.contains("Undo memory limit: purged")
            && m.contains(&format!("{} Undo", retained.undo))));
    for _ in 0..retained.undo {
        a.key(Key::Z, CTRL, "z");
    }
    let floor = snapshot(&a);
    a.key(Key::Z, CTRL, "z");
    assert_eq!(snapshot(&a), floor);
    assert_eq!(a.scene.doc.objects.len(), 5 - retained.undo);
    assert!(
        doc(&a).history_usage().retained_bytes <= retained.budget_bytes,
        "Redo charged too"
    );
    a.history
        .authority
        .as_mut()
        .unwrap()
        .doc
        .set_undo_memory_budget(0);
    assert!(!doc(&a).can_redo());
    assert_eq!(doc(&a).history_usage().retained_bytes, 0);
}

#[test]
fn new_edit_after_undo_clears_redo() {
    let mut a = app();
    edit(&mut a, "Line\n0,0,0\n2,0,0\n");
    a.key(Key::Z, CTRL, "z");
    assert!(doc(&a).can_redo());
    edit(&mut a, "Line\n0,0,0\n3,0,0\n");
    assert!(!doc(&a).can_redo());
    let before = snapshot(&a);
    a.key(Key::Y, CTRL, "y");
    assert_eq!(snapshot(&a), before);
}

#[test]
fn keyboard_menu_toolbar_cancel_first_then_undo_same_history() {
    // Routes: keyboard, Edit menu, and the toolbar when one carries Undo. Today's
    // left toolbar (toolbar_data.SIDEBAR, c-ui-toolbars) has no Undo button -- only
    // the unshown authored Standard category did -- so the toolbar route runs only
    // when a shown button has it.
    for route in 0..3 {
        if route == 2 && !has_toolbar_button("undo") {
            continue;
        }
        let mut a = app();
        edit(&mut a, "Line\n0,0,0\n2,0,0\n");
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        paint(&mut a);
        a.type_text("Circle\n0,0,0\n");
        assert!(a.runner.active_name().is_some());
        let undo = |a: &mut App| match route {
            0 => {
                a.key(Key::Z, CTRL, "z");
            }
            1 => chrome_history(a, "undo", false),
            _ => chrome_history(a, "undo", true),
        };
        let before = snapshot(&a);
        undo(&mut a);
        assert!(
            a.runner.active_name().is_none(),
            "first press cancels route {route}"
        );
        assert_eq!(snapshot(&a), before, "first press does not Undo");
        undo(&mut a);
        assert!(
            a.scene.doc.objects.is_empty(),
            "second press Undo route {route}"
        );
        if route == 0 {
            a.key(Key::Y, CTRL, "y");
        } else {
            chrome_history(&mut a, "redo", route == 2);
        }
        assert_eq!(snapshot(&a), before);
    }
}

#[test]
fn named_cplane_and_properties_share_the_document_history() {
    let mut a = app();
    edit(&mut a, "Line\n0,0,0\n2,0,0\n");
    let id = doc(&a).object_ids()[0];
    let before = doc(&a).object(id).unwrap().clone();
    let authority = a.history.authority.as_mut().unwrap();
    let mut tx = authority.doc.begin("Properties");
    tx.set_object_name(id, "renamed").unwrap();
    assert!(tx.commit());
    let authority = a.history.authority.as_mut().unwrap();
    let mut tx = authority.doc.begin("CPlane");
    tx.set_named_cplanes(vec![hd::NamedCPlane {
        name: "fixture".into(),
        origin: [1.0, 2.0, 3.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        grid_spacing: 1.0,
        snap_spacing: 1.0,
        grid_line_count: 70,
        thick_line_frequency: 5,
        depth_buffered: true,
    }])
    .unwrap();
    assert!(tx.commit());
    assert_eq!(doc(&a).undo_count(), 3);
    a.key(Key::Z, CTRL, "z");
    assert!(doc(&a).named_cplanes().is_empty());
    a.key(Key::Z, CTRL, "z");
    assert_eq!(doc(&a).object(id).unwrap(), &before);
    a.key(Key::Z, CTRL, "z");
    assert!(doc(&a).object_ids().is_empty());
}

#[test]
fn active_viewport_cplanes_use_one_document_history_and_restore_runner() {
    use narwhal_host::camera::{CPLANE_FRONT, CPLANE_TOP};
    let mut a = app();
    a.scene.active = 0;
    let original: Vec<_> = a.scene.views.iter().map(|v| v.camera.cplane).collect();
    edit(&mut a, "Line\n0,0,0\n2,0,0\n");
    edit(&mut a, "CPlane World Front\n");
    assert_eq!(a.scene.views[0].camera.cplane, CPLANE_FRONT);
    for (k, p) in original.iter().enumerate().skip(1) {
        assert_eq!(&a.scene.views[k].camera.cplane, p);
    }
    edit(&mut a, "Line\n0,0,0\n2,0,0\n");
    let id = doc(&a).object_ids()[1];
    let mut tx = a
        .history
        .authority
        .as_mut()
        .unwrap()
        .doc
        .begin("Properties");
    tx.set_object_name(id, "same history").unwrap();
    assert!(tx.commit());
    a.key(Key::Z, CTRL, "z");
    assert_eq!(a.scene.views[0].camera.cplane, CPLANE_FRONT);
    a.key(Key::Z, CTRL, "z");
    assert_eq!(a.scene.doc.objects.len(), 1);
    a.key(Key::Z, CTRL, "z");
    assert_eq!(a.scene.views[0].camera.cplane, CPLANE_TOP);
    assert_eq!(a.runner.cplane.z, [0.0, 0.0, 1.0], "runner follows Undo");
    a.key(Key::Z, CTRL, "z");
    assert!(a.scene.doc.objects.is_empty());
    a.key(Key::Y, CTRL, "y");
    a.key(Key::Y, CTRL, "y");
    assert_eq!(a.scene.views[0].camera.cplane, CPLANE_FRONT);
    assert_eq!(a.runner.cplane.z, [0.0, -1.0, 0.0], "runner follows Redo");
    let n = doc(&a).undo_count();
    assert!(
        !a.set_viewport_cplane(0, CPLANE_FRONT).unwrap(),
        "no-op produces no record"
    );
    assert_eq!(doc(&a).undo_count(), n);
    let bad = [[0.0; 3]; 4];
    assert!(a.set_viewport_cplane(0, bad).is_err());
    assert_eq!(doc(&a).undo_count(), n, "invalid plane is not an edit");
}

#[test]
fn budget_charges_real_exact_archives_and_masters_and_applies_on_commit() {
    let mut a = app();
    edit(&mut a, "Cylinder\n0,0,0\n5\n4\n");
    let id = doc(&a).object_ids()[0];
    let object = doc(&a).object(id).unwrap();
    let archive = match &object.geometry.payload {
        hd::Payload::Archive(b) => b.len(),
        _ => panic!("actual archived cylinder"),
    };
    let master = object
        .master
        .as_ref()
        .expect("actual measured OCCT master")
        .bintools
        .len();
    a.history.authority.as_mut().unwrap().doc.clear_history();
    let mut tx = a
        .history
        .authority
        .as_mut()
        .unwrap()
        .doc
        .begin("Rename cylinder");
    tx.set_object_name(id, "charged cylinder").unwrap();
    assert!(tx.commit());
    let charge = doc(&a).history_usage().retained_bytes;
    assert!(charge>=2*(archive+master),"before/after exact payloads must both be charged: {charge} archive={archive} master={master}");
    a.history
        .authority
        .as_mut()
        .unwrap()
        .doc
        .set_undo_memory_budget(charge);
    let before = doc(&a).object(id).unwrap().clone();
    let mut tx = a
        .history
        .authority
        .as_mut()
        .unwrap()
        .doc
        .begin("Large property");
    tx.set_object_user_text(id, "large", Some(&"x".repeat(100_000)))
        .unwrap();
    assert!(tx.commit());
    assert_eq!(
        doc(&a).undo_count(),
        0,
        "an oversized new record is purged, not allowed to exceed the budget"
    );
    assert_eq!(doc(&a).history_usage().retained_bytes, 0);
    assert_ne!(
        doc(&a).object(id).unwrap(),
        &before,
        "purging history does not cancel the edit"
    );
    assert_eq!(
        doc(&a).object(id).unwrap().master,
        before.master,
        "exact manufacturing master unchanged"
    );
    a.sync();
    assert!(a
        .hud
        .cmd
        .transcript()
        .iter()
        .any(|s| s.contains("0 Undo and 0 Redo")));
}
