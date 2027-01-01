//! SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::app::tests::{app, typed};

fn said(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap_or_default()
}
fn undos(a: &App) -> usize {
    a.history.authority.as_ref().unwrap().doc.undo_count()
}
fn ids(a: &App) -> Vec<hd::Id> {
    a.scene.doc.objects.iter().map(|o| hd::Id(o.id)).collect()
}
fn boxes(a: &App) -> Vec<[f64; 6]> {
    let doc = &a.history.authority.as_ref().unwrap().doc;
    ids(a)
        .iter()
        .map(|id| doc.placement_bounds(*id).unwrap())
        .collect()
}
/// Every box is the wanted one within 1e-9.
#[track_caller]
fn same(got: &[[f64; 6]], want: &[[f64; 6]]) {
    assert_eq!(got.len(), want.len(), "{got:?}");
    for (g, w) in got.iter().zip(want) {
        let off = g.iter().zip(w).map(|(g, w)| (g - w).abs());
        assert!(off.fold(0.0, f64::max) < 1e-9, "{g:?} is not {w:?}");
    }
}
/// An app with a 10 x 4 x 2 box from the origin.
fn ten() -> App {
    assert!(hd::opennurbs_available(), "this test must not skip");
    let mut a = app();
    typed(&mut a, "Box\n0,0,0\n10,4,0\n2\n");
    same(&boxes(&a), &[[0., 0., 0., 10., 4., 2.]]);
    a
}
const TEN: [f64; 6] = [0., 0., 0., 10., 4., 2.];
/// The box twice as long in X about its centre.
const TWENTY: [f64; 6] = [-5., 0., 0., 15., 4., 2.];

/// Acceptance: X size 20 on a 10-wide box scales it 2x in X as one Undo step, and a saved
/// file has it.
#[test]
fn box_edit_x_size_20_doubles_a_10_wide_box_in_x() {
    let mut a = ten();
    let n = undos(&a);
    typed(&mut a, "SelAll\nBoxEdit\n");
    assert_eq!(
        a.prompt(),
        "Edit the box. Press Enter to apply ( SizeX=10  SizeY=4  SizeZ=2  Position=5,2,1  \
         Rotation=0,0,0  Uniform=No  Copy=No ):"
    );
    typed(&mut a, "SizeX=20\n");
    assert!(a.prompt().contains("SizeX=20  SizeY=4 "), "{}", a.prompt());
    assert_eq!(undos(&a), n, "nothing happens before Enter");
    same(&boxes(&a), &[TEN]);
    typed(&mut a, "\n");
    assert_eq!(
        said(&a),
        "BoxEdit: edited 1 object(s), size 20,4,2, centre 5,2,1, rotation 0,0,0"
    );
    same(&boxes(&a), &[TWENTY]);
    assert_eq!(undos(&a), n + 1);

    let dir = std::env::temp_dir().join(format!("nw-box-edit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("edited.3dm");
    let id = ids(&a)[0];
    let doc = &mut a.history.authority.as_mut().unwrap().doc;
    doc.save_3dm_copy(&file).unwrap();
    let read = hd::Document::open_3dm(&file).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    same(&[read.placement_bounds(id).unwrap()], &[TWENTY]);

    typed(&mut a, "Undo\n");
    same(&boxes(&a), &[TEN]);
    typed(&mut a, "Redo\n");
    same(&boxes(&a), &[TWENTY]);
}

/// Acceptance: the exact master moves with it: six planar faces, twice the volume.
#[cfg(feature = "exact")]
#[test]
fn box_edit_takes_the_master_along() {
    let mut a = ten();
    let master = |a: &App| {
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let m = doc
            .object(ids(a)[0])
            .unwrap()
            .master
            .clone()
            .expect("master");
        serde_json::Value::Object((*m.summary).clone())
    };
    let before = master(&a);
    typed(&mut a, "SelAll\nBoxEdit\nSizeX=20\n\n");
    let after = master(&a);
    let volume = |v: &serde_json::Value| v["volume"].as_f64().unwrap();
    assert!((volume(&before) - 80.0).abs() < 1e-9, "{before}");
    assert!((volume(&after) - 160.0).abs() < 1e-9, "{after}");
    assert_eq!(after["face_types"], before["face_types"], "{after}");
    assert_eq!(after["airtight"], true, "{after}");
}

/// A solid without a recipe, a cylinder of radius 1 and height 2: twice as wide in X it is
/// an exact elliptic one of twice the volume.
#[cfg(feature = "exact")]
#[test]
fn box_edit_scales_a_solid_that_has_only_its_master() {
    let mut a = app();
    let bytes = crate::exact::replay(r#"{"kind":"cylinder","radius":1,"height":2}"#).unwrap();
    let solid = Geometry::Solid(crate::exact::Source::Master(bytes));
    a.history.add(&mut a.scene.doc, solid).unwrap();
    a.scene.rebuild();
    typed(&mut a, "SelAll\nBoxEdit\nSizeX=4\n\n");
    let doc = &a.history.authority.as_ref().unwrap().doc;
    let master = doc.object(ids(&a)[0]).unwrap().master.clone().unwrap();
    let volume = master.summary["volume"].as_f64().unwrap();
    assert!(
        (volume - 4.0 * std::f64::consts::PI).abs() < 1e-6,
        "{volume}"
    );
    assert_eq!(master.summary["airtight"], true);
    let b = boxes(&a)[0];
    for (got, want) in b.iter().zip([-2., -1., 0., 2., 1., 2.]) {
        assert!((got - want).abs() < 1e-6, "{b:?}");
    }
}

/// Acceptance: values that change nothing record no Undo step and make no copy.
#[test]
fn box_edit_with_unchanged_values_records_nothing() {
    let mut a = ten();
    let n = undos(&a);
    for answers in [
        "\n",
        "SizeX=10\nPosition=5,2,1\nRotation=0\n\n",
        "SizeX=20\nSizeX=10\n\n",
        "Rotation=360\n\n",
        "Uniform=Yes\n\n",
        "Copy=Yes\n\n",
    ] {
        typed(&mut a, &format!("SelAll\nBoxEdit\n{answers}"));
        assert!(a.crv_tool.is_none(), "{answers:?}");
        assert_eq!(
            said(&a),
            "BoxEdit: the box is as it was; nothing changed",
            "{answers:?}"
        );
        same(&boxes(&a), &[TEN]);
        assert_eq!(undos(&a), n, "{answers:?}");
    }
}

/// Size about the centre, then the turn, then the move to the new centre.
#[test]
fn box_edit_moves_and_turns_the_box() {
    let mut a = ten();
    typed(&mut a, "SelAll\nBoxEdit\nPosition=0,0,1\n\n");
    same(&boxes(&a), &[[-5., -2., 0., 5., 2., 2.]]);
    // One number is a turn about Z.
    typed(&mut a, "SelAll\nBoxEdit\nRotation=90\n\n");
    same(&boxes(&a), &[[-2., -5., 0., 2., 5., 2.]]);
    // X then Z: the 4 x 10 x 2 box stands up (4 x 2 x 10), then lies along Y (2 x 4 x 10).
    typed(&mut a, "SelAll\nBoxEdit\nRotation=90,0,90\n\n");
    same(&boxes(&a), &[[-1., -2., -4., 1., 2., 6.]]);
    // All three at once, on a fresh one.
    let mut a = ten();
    typed(
        &mut a,
        "SelAll\nBoxEdit\nSizeX=20\nRotation=90\nPosition=100,0,1\n\n",
    );
    same(&boxes(&a), &[[98., -10., 0., 102., 10., 2.]]);
}

/// With Uniform one size takes the others along, whichever comes first.
#[test]
fn box_edit_uniform_keeps_the_proportions() {
    for answers in [
        "Uniform=Yes\nSizeY=8\n\n",
        "SizeX=30\nSizeY=8\nUniform=Yes\n\n",
    ] {
        let mut a = ten();
        typed(&mut a, &format!("SelAll\nBoxEdit\n{answers}"));
        same(&boxes(&a), &[[-5., -2., -1., 15., 6., 3.]]);
    }
}

/// Copy leaves the original and adds the edited one, as one Undo step.
#[test]
fn box_edit_copy_leaves_the_original() {
    let mut a = ten();
    let n = undos(&a);
    typed(&mut a, "SelAll\nBoxEdit\nCopy=Yes\nSizeX=20\n\n");
    same(&boxes(&a), &[TEN, TWENTY]);
    assert_eq!(undos(&a), n + 1);
    assert!(
        said(&a).contains("copied and edited 1 object(s)"),
        "{}",
        said(&a)
    );
}

/// Several objects have one box and keep their places in it.
#[test]
fn box_edit_takes_several_objects_as_one() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n2,0,0\nPoint\n10,4,0\n");
    let n = undos(&a);
    typed(&mut a, "SelAll\nBoxEdit\n");
    assert!(
        a.prompt()
            .contains("SizeX=10  SizeY=4  SizeZ=0  Position=5,2,0"),
        "{}",
        a.prompt()
    );
    typed(&mut a, "SizeX=20\n\n");
    same(
        &boxes(&a),
        &[[-5., 0., 0., -1., 0., 0.], [15., 4., 0., 15., 4., 0.]],
    );
    assert_eq!(undos(&a), n + 1);
}

/// The box is measured and edited along the CPlane the command starts in: here X is the
/// world's (0.6,0.8,0), and the line lies along it.
#[test]
fn box_edit_works_along_the_cplane() {
    let mut a = app();
    typed(&mut a, "Line\n1,0,0\n4,4,0\n");
    a.scene.camera_mut().cplane = [[1., 0., 0.], [0.6, 0.8, 0.], [-0.8, 0.6, 0.], [0., 0., 1.]];
    typed(&mut a, "SelAll\nBoxEdit\n");
    assert!(a.prompt().contains("( SizeX=5  "), "{}", a.prompt());
    assert!(a.prompt().contains("Position=2.5,0,0"), "{}", a.prompt());
    // Twice as long, its near end at the CPlane origin: 10 along (0.6,0.8,0).
    typed(&mut a, "SizeX=10\nPosition=5,0,0\n\n");
    same(&boxes(&a), &[[1., 0., 0., 7., 8., 0.]]);
}

/// An option given by name alone asks for its value; Enter keeps it; Esc leaves all as it was.
#[test]
fn box_edit_asks_for_a_value_and_esc_leaves_everything() {
    let mut a = ten();
    let n = undos(&a);
    typed(&mut a, "BoxEdit\n");
    assert_eq!(a.prompt(), "Select objects to edit by their box:");
    a.scene.selected = vec![0];
    typed(&mut a, "\nSizeX\n");
    assert_eq!(a.prompt(), "Size in X <10>:");
    typed(&mut a, "20\nPosition\n");
    assert_eq!(a.prompt(), "Centre of the box, x,y,z <5,2,1>:");
    typed(&mut a, "\nRotation\n");
    assert_eq!(
        a.prompt(),
        "Rotation about Z, or about X,Y,Z, in degrees <0,0,0>:"
    );
    typed(&mut a, "90\n");
    assert!(
        a.prompt()
            .contains("SizeX=20  SizeY=4  SizeZ=2  Position=5,2,1  Rotation=0,0,90"),
        "{}",
        a.prompt()
    );
    a.key(crate::app::Key::Esc, 0, "");
    assert!(a.crv_tool.is_none());
    same(&boxes(&a), &[TEN]);
    assert_eq!(undos(&a), n);
}

/// What cannot be done is refused by name, and the command goes on with the old values.
#[test]
fn box_edit_refuses_by_name() {
    let mut a = ten();
    let n = undos(&a);
    typed(&mut a, "SelAll\nBoxEdit\n");
    let start = a.prompt();
    for (answer, why) in [
        (
            "SizeX=0",
            "BoxEdit: SizeX must be a number above 0, not \"0\"",
        ),
        (
            "SizeY=-4",
            "BoxEdit: SizeY must be a number above 0, not \"-4\"",
        ),
        (
            "SizeZ=inf",
            "BoxEdit: SizeZ must be a number above 0, not \"inf\"",
        ),
        (
            "SizeX=1,2",
            "BoxEdit: SizeX must be a number above 0, not \"1,2\"",
        ),
        (
            "Position=1,2",
            "BoxEdit: Position must be three numbers x,y,z, not \"1,2\"",
        ),
        (
            "Rotation=a",
            "BoxEdit: Rotation must be one angle or three angles x,y,z in degrees, not \"a\"",
        ),
        ("Uniform=perhaps", "BoxEdit: Uniform must be Yes or No"),
        (
            "20",
            "BoxEdit: type an option such as SizeX=20, or press Enter to apply",
        ),
    ] {
        typed(&mut a, &format!("{answer}\n"));
        assert_eq!(said(&a), why);
        assert_eq!(a.prompt(), start, "{answer}");
    }
    a.key(crate::app::Key::Esc, 0, "");
    same(&boxes(&a), &[TEN]);
    assert_eq!(undos(&a), n);

    // A flat box has no height to change, asked for by name or with a value.
    let mut a = app();
    typed(&mut a, "Rectangle\n0,0,0\n3,2,0\nSelAll\nBoxEdit\n");
    for answer in ["SizeZ=1\n", "SizeZ\n"] {
        typed(&mut a, answer);
        assert_eq!(
            said(&a),
            "BoxEdit: the box is flat in Z, so that size cannot be changed"
        );
        assert!(a.prompt().contains("SizeZ=0"), "{}", a.prompt());
    }
}

/// Selected control points are not edited as if they were the whole object.
#[test]
fn box_edit_refuses_control_points() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n4,2,0\n");
    let (n, id) = (undos(&a), ids(&a)[0]);
    a.scene.selected = vec![0];
    a.sel_points = vec![(id.0, 1)];
    typed(&mut a, "BoxEdit\n");
    assert_eq!(
        said(&a),
        "BoxEdit of control points is not implemented yet; nothing changed"
    );
    assert!(a.crv_tool.is_none());
    same(&boxes(&a), &[[0., 0., 0., 4., 2., 0.]]);
    assert_eq!(undos(&a), n);
}

/// Acceptance: the command line runs it, it has a help line, and its own menu row runs it.
#[test]
fn box_edit_is_in_the_command_line_the_help_and_a_menu() {
    use narwhal_host_chrome::content::MenuRow;
    let mut a = app();
    a.enable_chrome().unwrap();
    let menus = a.hud.chrome.as_ref().unwrap().menus();
    let (_, transform) = menus.iter().find(|(n, _)| *n == "Transform").unwrap();
    let row = transform.iter().any(|r| {
        matches!(r, MenuRow::Submenu { label, rows, enabled: true } if label == "Scale"
            && rows.iter().any(|r| matches!(r,
                MenuRow::Item { label, command: Some(c), enabled: true }
                    if label == "Box Edit" && c == "boxedit")))
    });
    let reached = (
        crate::app::HOST_RUN_COMMANDS.contains(&"BoxEdit"),
        crate::app::HOST_DISPATCH_KEYS.contains(&"boxedit"),
        crate::help_lines::HELP.iter().any(|(k, _)| *k == "BoxEdit"),
        row,
    );
    assert_eq!(reached, (true, true, true, true));
}
