// SPDX-License-Identifier: GPL-3.0-or-later
//! Esc retires every private input session (RT-02): after one Esc the next typed
//! command is a command -- it starts AND completes -- never swallowed as the stale
//! session's input. A prompt that merely reads "Command:" is not evidence: these tests
//! draw a line with the next command.
use super::tests::{app, four_views, last, typed};
use super::*;
use narwhal_host_gumball as hg;

/// The next command really runs: Line starts and draws a line.
fn next_line_runs(a: &mut App, what: &str) {
    let n = a.scene.doc.objects.len();
    typed(a, "Line\n");
    assert!(
        a.prompt().starts_with("Start of line"),
        "{what}: Line did not start ({:?}; {:?})",
        a.prompt(),
        last(a)
    );
    typed(a, "10,10,0\n12,10,0\n");
    assert_eq!(a.scene.doc.objects.len(), n + 1, "{what}: {:?}", last(a));
}

fn esc(a: &mut App) {
    a.key(Key::Esc, 0, "");
}

#[test]
fn selwindow_esc_before_and_after_a_corner_frees_the_next_command() {
    for corner in ["", "-1,-1\n"] {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        a.scene.selected.clear();
        typed(&mut a, "SelWindow\n");
        typed(&mut a, corner);
        assert!(a.sel_rect_cmd.is_some(), "the fixture runs SelWindow");
        esc(&mut a);
        assert!(a.sel_rect_cmd.is_none());
        assert_eq!(last(&a), "Selection cancelled");
        next_line_runs(&mut a, &format!("SelWindow {corner:?}"));
    }
}

#[test]
fn gumball_numeric_esc_frees_the_next_command() {
    let mut a = four_views();
    a.scene.active = 0;
    typed(&mut a, "Line\n0,0,0\n4,0,0\n");
    a.scene.selected = vec![0];
    a.sync();
    let cam = a.scene.views[0].camera;
    let w = crate::gumball::widget(&cam, [2.0, 0.0, 0.0]).unwrap();
    let h = w
        .handles
        .iter()
        .find(|h| h.kind == hg::KIND_MOVE && h.axis == 0)
        .expect("handle");
    let line = &h.hot[0];
    let (x, y) = snap::project(&cam, line[line.len() / 2]).unwrap();
    a.press_with(x, y, false, false);
    a.release(x, y);
    assert_eq!(last(&a), "Gumball: type the Distance");
    esc(&mut a);
    assert!(a.gum_typed.is_none());
    next_line_runs(&mut a, "Gumball numeric");
    // The selected line did not move.
    let Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
        panic!()
    };
    assert_eq!(c.cvs[0], 0.0);
}

#[test]
fn set_object_name_esc_frees_the_next_command() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n4,0,0\n");
    a.scene.selected = vec![0];
    typed(&mut a, "SetObjectName\n");
    assert!(a.prop_prompt.is_some(), "the fixture asks for a name");
    esc(&mut a);
    assert!(a.prop_prompt.is_none());
    next_line_runs(&mut a, "SetObjectName");
    assert_eq!(a.scene.doc.objects.len(), 2);
}

#[test]
fn layer_rename_esc_frees_the_next_command() {
    let mut a = app();
    a.layer_menu(1, narwhal_ui_core::layer_popup::MenuItem::Rename);
    assert!(a.renaming.is_some(), "the fixture renames a layer");
    // The first Esc clears the offered old name, the second cancels the rename.
    esc(&mut a);
    esc(&mut a);
    assert!(a.renaming.is_none());
    next_line_runs(&mut a, "layer Rename");
}

/// Audit sweep: every command that may open a private intake, cancelled with one Esc
/// right after it starts, leaves the next command free.
#[test]
fn every_special_intake_is_retired_by_one_esc() {
    let cmds = [
        "SelWindow",
        "SelCrossing",
        "SelVisible",
        "SelColor",
        "CPlane",
        "Text",
        "Hatch",
        "Leader",
        "Dim",
        "Insert",
        "Picture",
        "Distance",
        "Angle",
        "Radius",
        "Length",
        "Area",
        "AreaCentroid",
        "Volume",
        "EvaluatePt",
        "Fillet",
        "Chamfer",
        "Offset",
        "Extend",
        "Trim",
        "Split",
        "Join",
        "Explode",
        "Rebuild",
        "ChangeDegree",
        "BlendCrv",
        "Point",
        "Circle",
        "Arc",
        "Rectangle",
        "Polyline",
        "Curve",
        "InterpCrv",
        "Move",
        "Copy",
        "Rotate",
        "Scale",
        "Mirror",
        "Array",
        "Extrude",
        "ExtrudeCrv",
        "Loft",
        "Sweep1",
        "Revolve",
        "Pipe",
        "Project",
        "Intersect",
        "Contour",
        "Section",
        "SetObjectName",
        "SetObjectLayer",
        "Layer",
        "Open",
        "New",
        "Import",
        "SaveAs",
        "Units",
    ];
    let mut failed = Vec::new();
    for cmd in cmds {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Circle\n0,0,0\n2\n");
        a.scene.selected = vec![0];
        typed(&mut a, &format!("{cmd}\n"));
        esc(&mut a);
        // A dialog the command opened closes on its own Esc first.
        if a.hud.dialog.is_some() {
            esc(&mut a);
        }
        let n = a.scene.doc.objects.len();
        typed(&mut a, "Line\n");
        let ok = a.prompt().starts_with("Start of line");
        typed(&mut a, "10,10,0\n12,10,0\n");
        if !ok || a.scene.doc.objects.len() != n + 1 {
            failed.push(format!("{cmd}: {:?}", last(&a)));
        }
    }
    assert!(failed.is_empty(), "stale after Esc: {failed:#?}");
}

/// The same cancellations with the full chrome on (the shipped window's key path).
mod with_chrome {
    use super::*;
    use crate::document::Document;
    use crate::render::Mode;
    use crate::Scene;

    const W: u32 = 1280;
    const H: u32 = 800;

    fn chrome_app() -> App {
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, H);
        a.width = W;
        a.enable_chrome().unwrap();
        a.resize(W, H);
        a
    }

    fn put(a: &mut App, s: &str) {
        a.type_text(s);
        a.hud
            .encode(W, H, &mut |s: &str, px: f64| s.len() as f64 * px * 0.5)
            .unwrap();
    }

    fn line_runs(a: &mut App, what: &str) {
        let n = a.scene.doc.objects.len();
        put(a, "Line\n");
        assert!(
            a.prompt().starts_with("Start of line"),
            "{what}: {:?}",
            last(a)
        );
        put(a, "10,10,0\n12,10,0\n");
        assert_eq!(a.scene.doc.objects.len(), n + 1, "{what}: {:?}", last(a));
    }

    #[test]
    fn popup_selwindow_and_gumball_cancel_with_chrome() {
        // Choose popup: Enter, text and Esc stay the popup's.
        let mut a = chrome_app();
        put(&mut a, "Line\n0,0,0\n4,0,0\n");
        put(&mut a, "Line\n0,0,0\n4,0,0\n");
        a.scene.selected.clear();
        let (x, y) = snap::project(a.scene.camera(), [2.0, 0.0, 0.0]).unwrap();
        a.click(x, y);
        assert!(a.hud.choose_popup.is_some(), "the Choose menu");
        a.key(Key::Ret, 0, "");
        a.key(Key::Other, 0, "x");
        assert!(a.runner.active_name().is_none());
        assert_eq!(a.hud.cmd.text(), "");
        a.key(Key::Esc, 0, "");
        assert!(a.hud.choose_popup.is_none());
        line_runs(&mut a, "chrome Choose");
        // SelWindow after its first corner.
        put(&mut a, "SelWindow\n-1,-1\n");
        a.key(Key::Esc, 0, "");
        line_runs(&mut a, "chrome SelWindow");
        // Gumball numeric intake.
        a.scene.selected = vec![0];
        a.sync();
        let view = a.scene.active;
        let cam = a.scene.views[view].camera;
        let w = crate::gumball::widget(&cam, [2.0, 0.0, 0.0]).unwrap();
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == hg::KIND_MOVE && h.axis == 0)
            .expect("handle");
        let line = &h.hot[0];
        let (x, y) = snap::project(&cam, line[line.len() / 2]).unwrap();
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert_eq!(last(&a), "Gumball: type the Distance");
        a.key(Key::Esc, 0, "");
        line_runs(&mut a, "chrome Gumball");
    }
}
