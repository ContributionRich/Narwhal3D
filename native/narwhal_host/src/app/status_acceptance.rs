//! Status acceptance exercises host input, document authority and encoded status text.
use super::{
    tests::{app, typed},
    App,
};

fn status_bytes(a: &mut App) -> Vec<u8> {
    a.hud
        .encode(a.width, a.height, &mut |s: &str, _: f64| {
            s.len() as f64 * 7.0
        })
        .unwrap()
}
fn text(bytes: &[u8], want: &str) -> bool {
    bytes.windows(want.len()).any(|w| w == want.as_bytes())
}
fn toggle(a: &mut App, pane: &str) {
    let y = a.height as f64 - 8.0;
    let x = (0..a.width)
        .find(|x| {
            a.hud
                .status_pane_at(*x as f64, y, a.width, a.height)
                .as_deref()
                == Some(pane)
        })
        .unwrap_or_else(|| panic!("actual clickable status pane {pane}"));
    // Separate clicks, not a double-click (the window's clock would have moved on).
    a.chrome_click.0 = f64::NEG_INFINITY;
    a.click(x as f64, y);
    a.sync();
}
fn top(a: &mut App) {
    a.scene.camera_mut().rotation = crate::camera::VIEW_TOP;
    a.scene.camera_mut().parallel = true;
    a.scene.camera_mut().cplane = crate::camera::CPLANE_TOP;
    a.sync();
}

#[test]
fn status_cursor_is_in_the_view_cplane_to_document_tolerance() {
    let mut a = app();
    top(&mut a);
    let local = [2.375, -1.625, 0.0];
    for plane in [
        crate::camera::CPLANE_TOP,
        [
            [7.0, -3.0, 0.0],
            [0.0, 1.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        ],
    ] {
        a.scene.camera_mut().cplane = plane;
        let world =
            [0, 1, 2].map(|i| plane[0][i] + local[0] * plane[1][i] + local[1] * plane[2][i]);
        let pixel = crate::snap::project(a.scene.camera(), world).unwrap();
        a.cursor(pixel.0, pixel.1);
        let got = a.hud.coordinates().unwrap();
        let tolerance = a.history.authority.as_ref().unwrap().doc.units().1;
        for i in 0..3 {
            assert!(
                (got[i] - local[i]).abs() <= tolerance,
                "{got:?} vs {local:?}"
            );
        }
    }
}

#[test]
fn status_ortho_click_shortcut_and_next_line_share_the_constraint() {
    let mut a = app();
    top(&mut a);
    assert!(!a.hud.flag("ortho"));
    toggle(&mut a, "ortho");
    assert!(a.hud.flag("ortho"));
    a.shortcut("F8", 0).unwrap();
    assert!(!a.hud.flag("ortho"));
    a.shortcut("F8", 0).unwrap();
    typed(&mut a, "Line\n0,0,0\n");
    let pixel = crate::snap::project(a.scene.camera(), [4.0, 1.0, 0.0]).unwrap();
    a.cursor(pixel.0, pixel.1);
    a.click(pixel.0, pixel.1);
    typed(&mut a, "\n");
    let authority = a.history.authority.as_ref().unwrap();
    let id = *authority.doc.object_ids().last().unwrap();
    let bounds = authority.doc.what(id).unwrap().facts.extents;
    assert!(
        (bounds[3] - 4.0).abs() < 1e-8 && bounds[4].abs() < 1e-8,
        "{bounds:?}"
    );
}

#[test]
fn status_units_follow_document_changes_not_screenshot_defaults() {
    let mut a = app();
    for (units, name) in [(4, "Meters"), (8, "Inches"), (2, "Millimeters")] {
        let mut tx = a.history.authority.as_mut().unwrap().doc.begin("Units");
        tx.set_units(units, false).unwrap();
        tx.commit();
        a.sync();
        assert!(text(&status_bytes(&mut a), name), "{name} status label");
    }
}

#[test]
fn status_all_toggles_persist_without_document_changes() {
    let dir = std::env::temp_dir().join(format!("nw-status-prefs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("preferences.json");
    std::fs::write(&path, br#"{"theme":"dark","osnap_disabled":true}"#).unwrap();
    let mut a = app();
    a.width = 1600;
    a.resize(1600, a.height);
    a.load_prefs(path.clone());
    let count = a.history.authority.as_ref().unwrap().doc.undo_count();
    let dirty = a.history.authority.as_ref().unwrap().doc.edit_state();
    for key in ["grid_snap", "ortho", "planar", "osnap", "gumball"] {
        toggle(&mut a, key);
    }
    a.save_prefs().unwrap();
    let mut b = app();
    b.load_prefs(path.clone());
    for key in ["grid_snap", "ortho", "planar", "osnap", "gumball"] {
        assert_eq!(b.hud.flag(key), a.hud.flag(key), "{key}");
    }
    assert_eq!(
        a.history.authority.as_ref().unwrap().doc.undo_count(),
        count
    );
    assert_eq!(
        a.history.authority.as_ref().unwrap().doc.edit_state(),
        dirty
    );
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["theme"], "dark");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
/// MEASURED today (ui.py `_track_cursor`; PARITY2 #10 pairs): over chrome or outside the
/// views the readout keeps its last numbers ("v7 retains the last real model
/// coordinates"); it reads "x - y - z -" only before the cursor has been over a view.
fn status_outside_viewport_keeps_the_last_coordinates() {
    let mut a = app();
    top(&mut a);
    assert!(text(&status_bytes(&mut a), "x -  y -  z -"));
    let c = a.scene.camera();
    let (x, y) = (c.x0 + c.width * 0.5, c.y0 + c.height * 0.5);
    a.cursor(x, y);
    let last = a.hud.coordinates();
    assert!(last.is_some());
    a.cursor(-10.0, -10.0);
    assert_eq!(a.hud.coordinates(), last, "kept over chrome");
}

#[test]
/// MEASURED run7 splitters_window 01-06: a divider between panes is outside every
/// Blender VIEW_3D area, so today keeps the last readout there too.
fn status_over_a_pane_divider_keeps_the_last_coordinates() {
    let mut a = super::tests::four_views();
    let v = a.scene.views[0].camera;
    a.cursor(v.x0 + v.width * 0.5, v.y0 + v.height * 0.5);
    let last = a.hud.coordinates();
    assert!(last.is_some());
    let gap = (v.x0 + v.width + 0.5, v.y0 + v.height * 0.5);
    assert!(
        a.scene.view_at(gap.0, gap.1).is_none(),
        "the probe is on a divider"
    );
    a.cursor(gap.0, gap.1);
    assert_eq!(a.hud.coordinates(), last, "kept over a divider");
}

#[test]
fn status_planar_sets_the_next_pick_elevation_and_f9_changes_grid_snap() {
    let mut a = app();
    top(&mut a);
    a.width = 1600;
    a.resize(1600, a.height);
    let grid = a.hud.flag("grid_snap");
    a.shortcut("F9", 0).unwrap();
    assert_eq!(a.hud.flag("grid_snap"), !grid);
    // MEASURED today's SnapCmd: its help line, then "GridSnap is On"/"Off".
    let t = a.hud.cmd.transcript();
    let want = format!("GridSnap is {}", if grid { "Off" } else { "On" });
    assert_eq!(t.last().map(String::as_str), Some(want.as_str()), "{t:?}");
    assert_eq!(t[t.len() - 2], "Snap: Toggle Grid Snap mode.", "{t:?}");
    a.shortcut("F9", 0).unwrap();
    assert_eq!(a.hud.flag("grid_snap"), grid);
    toggle(&mut a, "planar");
    assert!(a.hud.flag("planar"));
    typed(&mut a, "Line\n0,0,7\n");
    let p = crate::snap::project(a.scene.camera(), [4.0, 1.0, 0.0]).unwrap();
    let point = a.snapped(p.0, p.1).unwrap().point;
    assert!((point[2] - 7.0).abs() < 1e-9, "planar pick {point:?}");
    a.shortcut("F8", 0).unwrap();
    assert!(a.hud.flag("ortho"), "F8 remains usable during point input");
    let point = a.snapped(p.0, p.1).unwrap().point;
    assert!(
        point[1].abs() < 1e-9 && (point[2] - 7.0).abs() < 1e-9,
        "combined constraints {point:?}"
    );
}

/// MEASURED ui.py `statusbar_click`: each toggle pane logs its new state, and the CPlane
/// pane switches the coordinate readout between CPlane and World.
#[test]
fn status_toggles_say_what_they_did() {
    let mut a = app();
    let last = |a: &App| a.hud.cmd.transcript().last().cloned().unwrap_or_default();
    toggle(&mut a, "ortho");
    assert_eq!(last(&a), "Ortho on");
    toggle(&mut a, "ortho");
    assert_eq!(last(&a), "Ortho off");
    toggle(&mut a, "grid_snap");
    assert!(last(&a).starts_with("Grid Snap "), "{}", last(&a));
    // Today starts with Osnap on (the lit pane); the click that turns it off says so
    // (MEASURED pair osnap/osnap_toggles), and the next turns it back on.
    if !a.hud.flag("osnap") {
        a.hud.toggle("osnap");
        a.sync();
    }
    toggle(&mut a, "osnap");
    assert_eq!(last(&a), "Osnap is off");
    assert!(a.osnap.disabled && !a.hud.flag("osnap"));
    toggle(&mut a, "osnap");
    assert_eq!(last(&a), "Osnap is on");
    assert!(!a.osnap.disabled && a.hud.flag("osnap"));
    toggle(&mut a, "cplane");
    assert_eq!(last(&a), "Coordinate readout: World");
    assert!(a.hud.readout_world());
    toggle(&mut a, "cplane");
    assert_eq!(last(&a), "Coordinate readout: CPlane");
}

/// The Units and Absolute Tolerance panes open today's menus (ui.py
/// `NARWHAL_MT_status_units` / `_tolerance`); a row changes the document through
/// `-Units` as today's glue does, never "call_menu: not implemented".
#[test]
fn status_units_and_tolerance_menus() {
    let mut a = app();
    // The Absolute Tolerance pane is the last one: give it a full-width bar.
    a.resize(1600, a.height);
    // MEASURED today's app: a new document reads "Absolute Tolerance: 0.01".
    a.ensure_authority().unwrap();
    a.sync();
    let bytes = status_bytes(&mut a);
    assert!(
        text(&bytes, "Absolute Tolerance: 0.01"),
        "new-document tolerance"
    );
    toggle(&mut a, "tolerance");
    let rows = a.hud.choose_popup.as_ref().map(|p| p.1.clone()).unwrap();
    assert_eq!(
        rows,
        [
            "0.0001",
            "0.001",
            "\u{2713}0.01",
            "0.1",
            "1",
            "-",
            "Custom\u{2026}"
        ],
        "{:?}",
        a.hud.cmd.transcript()
    );
    let acts = a.popup_actions.take().unwrap();
    // A new document is today's 0.01 (ticked above); pick 0.001.
    a.popup_pick(acts, 1);
    assert_eq!(
        a.history.authority.as_ref().unwrap().doc.units().1,
        0.001,
        "{:?}",
        a.hud.cmd.transcript()
    );
    let bytes = status_bytes(&mut a);
    assert!(
        text(&bytes, "Absolute Tolerance: 0.001"),
        "the pane shows the value"
    );
    assert!(a.doc_prompt.is_none(), "the unit prompt was answered");
    // Custom…: the value dialog prefilled with the current tolerance; OK applies it.
    toggle(&mut a, "tolerance");
    let acts = a.popup_actions.take().unwrap();
    a.popup_pick(acts, 6); // after the separator
    assert_eq!(
        a.hud
            .dialog
            .as_ref()
            .map(|d| d.heading().to_string())
            .as_deref(),
        Some("Absolute Tolerance")
    );
    for _ in 0..5 {
        a.key(narwhal_ui_core::routing::Key::BackSpace, 0, "");
    }
    for ch in "0.05".chars() {
        a.key(narwhal_ui_core::routing::Key::Other, 0, &ch.to_string());
    }
    a.key(narwhal_ui_core::routing::Key::Ret, 0, "");
    assert_eq!(a.history.authority.as_ref().unwrap().doc.units().1, 0.05);
    // Units: the six choices with the current one ticked.
    toggle(&mut a, "units");
    let rows = a.hud.choose_popup.as_ref().map(|p| p.1.clone()).unwrap();
    assert_eq!(rows.len(), 6);
    assert!(
        rows.contains(&"\u{2713}Millimeters".to_string()),
        "{rows:?}"
    );
    assert!(!a
        .hud
        .cmd
        .transcript()
        .iter()
        .any(|l| l.contains("call_menu")));
}

/// MEASURED today's app (ui.py `_track_cursor` -> `pick_point`, fresh-eyes #11): the
/// readout is the cursor ray on the view's CPlane with no object snap, so over a box's
/// top in Perspective it still reads z 0.000 (native read the snapped top, z 20).
#[test]
fn status_readout_ignores_object_snaps() {
    let mut a = app();
    typed(&mut a, "Box\n-1,-1,0\n1,1,0\n2\n");
    let pixel = crate::snap::project(a.scene.camera(), [1.0, 1.0, 2.0]).unwrap();
    // The input must expose the bug: an object snap is live at this pixel (End, z 2).
    let snapped_z = |a: &App| a.snapped(pixel.0, pixel.1).map(|s| s.point[2]);
    if snapped_z(&a) != Some(2.0) {
        a.hud.toggle("osnap");
    }
    assert_eq!(snapped_z(&a), Some(2.0), "the box corner snaps");
    a.cursor(pixel.0, pixel.1);
    a.sync();
    let got = a
        .hud
        .coordinates()
        .unwrap_or_else(|| panic!("a readout at {pixel:?}"));
    assert!(got[2].abs() < 1e-9, "z on the CPlane: {got:?}");
}

/// MEASURED ui.py `_toolbar_cancel`: the Cancel button says so when nothing runs, and
/// cancels a running command like Esc.
#[test]
fn the_cancel_button_is_esc() {
    let mut a = app();
    a.run_chrome_command("cancel");
    assert_eq!(
        a.hud.cmd.transcript().last().map(String::as_str),
        Some("Cancel: no command is running")
    );
    typed(&mut a, "Line\n");
    assert!(a.busy().is_some());
    a.run_chrome_command("cancel");
    assert!(a.busy().is_none(), "{:?}", a.hud.cmd.transcript());
}

/// MEASURED today's window title (mouse_qa `windows`).
#[test]
fn the_window_title_is_todays() {
    assert_eq!(super::WINDOW_TITLE, "(Unsaved) - Narwhal 3D");
}

/// PARITY2 (a): a toolbar tooltip must not outlive the pointer. Leaving the window
/// from a button (the left toolbar sits on the window edge) ends the hover, so its
/// tooltip goes, as in today's app.
#[test]
fn leaving_the_window_drops_the_toolbar_tooltip() {
    use narwhal_host_chrome::Target;
    let mut a = app();
    a.width = 1920;
    a.enable_chrome().unwrap();
    a.resize(1920, 1048);
    status_bytes(&mut a);
    let h = a.height as f64;
    let r = a
        .hud
        .chrome
        .as_ref()
        .unwrap()
        .frame()
        .rect_of(&Target::Tool(0))
        .expect("a toolbar button is drawn");
    a.cursor((r[0] + r[2]) / 2.0, h - (r[1] + r[3]) / 2.0);
    let hover = |a: &App| a.hud.chrome.as_ref().unwrap().hover().cloned();
    assert_eq!(
        hover(&a),
        Some(Target::Tool(0)),
        "the input must hover a button"
    );
    assert!(a.cursor_left().redraw);
    assert_eq!(hover(&a), None);
}

/// MEASURED today (ui.py `statusbar_state`; QA run6 mouse/hover_tips 10-12): the CPlane
/// readout is on the ACTIVE pane's CPlane. Hovering Front while Top is active shows the
/// point on Front's plane in Top's (world) coordinates: "x -8.394 y 0.000 z -11.414".
#[test]
fn status_cplane_readout_uses_the_active_panes_cplane() {
    let mut a = super::tests::four_views();
    a.scene.active = 0;
    a.sync();
    let front = a.scene.views[2].camera;
    let world = [3.0, 0.0, -2.0];
    let pixel = crate::snap::project(&front, world).unwrap();
    a.cursor(pixel.0, pixel.1);
    assert_eq!(a.scene.active, 0, "hovering does not activate Front");
    let got = a.hud.coordinates().unwrap();
    for i in 0..3 {
        assert!((got[i] - world[i]).abs() < 1e-6, "{got:?} vs {world:?}");
    }
}
