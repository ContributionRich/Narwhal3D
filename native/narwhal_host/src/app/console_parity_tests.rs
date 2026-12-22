// SPDX-License-Identifier: GPL-3.0-or-later
//! Console and command parity with today's app, through the host's real routes (typed
//! lines, shortcuts, viewport clicks, panel toggles), from the real-input QA (#1-#4, #10
//! in NATIVE-MOUSE-QA).
use super::tests::{app, last, typed};
use super::*;
use narwhal_ui_core::keymap_policy::MOD_CTRL;

fn transcript(a: &App) -> Vec<String> {
    a.hud.cmd.transcript().to_vec()
}

fn box1(a: &mut App) {
    typed(a, "Box\n0,0,0\n2,2,0\n2\n");
}

/// #1: Ctrl+A on an idle empty line selects all (SelAll), and F10 then shows grips;
/// with text on the line Ctrl+A stays the line's.
#[test]
fn ctrl_a_selects_all_and_f10_shows_grips() {
    let mut a = app();
    typed(&mut a, "Polyline\n0,0,0\n5,0,0\n5,5,0\n\n");
    box1(&mut a);
    a.scene.selected.clear();
    assert!(a.shortcut("A", MOD_CTRL).is_some(), "Ctrl+A is a shortcut");
    assert_eq!(a.scene.selected.len(), 2, "{:?}", transcript(&a));
    let before = a.hud.marks.points.len();
    assert!(a.shortcut("F10", 0).is_some());
    a.hud
        .encode(super::tests::W, super::tests::H, &mut super::tests::mono)
        .unwrap();
    assert!(
        a.hud.marks.points.len() > before,
        "F10 shows grips after Ctrl+A"
    );
    a.scene.selected.clear();
    typed(&mut a, "Li");
    assert!(a.shortcut("A", MOD_CTRL).is_none(), "the line's select-all");
    assert!(a.scene.selected.is_empty());
}

/// #2: inside Move, a click on an object toggles it (no raw id, no double count) and
/// Enter takes the selection.
#[test]
fn move_picks_toggle_and_never_print_ids() {
    let mut a = app();
    box1(&mut a);
    a.scene.selected.clear();
    typed(&mut a, "Move\n");
    let (x, y) = snap::project(a.scene.camera(), [1.0, 1.0, 2.0]).unwrap();
    a.click(x, y);
    assert_eq!(a.scene.selected, vec![0]);
    a.click(x, y);
    assert!(a.scene.selected.is_empty(), "a second click deselects");
    a.click(x, y);
    let t = transcript(&a).join("\n");
    assert!(!t.contains("so far"), "{t}");
    assert!(!t.contains("-0000-"), "no raw ids: {t}");
    typed(&mut a, "\n");
    assert!(
        a.prompt().to_lowercase().contains("point"),
        "Enter took the selection: {:?}",
        a.prompt()
    );
}

/// #3: "E" completes to EdgeSrf (today's alphabetical prefix order), never Exit.
#[test]
fn a_bare_e_runs_edgesrf_not_exit() {
    let mut a = app();
    box1(&mut a);
    typed(&mut a, "Zoom\n");
    assert!(transcript(&a).iter().any(|l| l == "Zoomed to extents"));
    typed(&mut a, "E\n");
    assert!(!a.exit_approved());
    let t = transcript(&a).join("\n");
    assert!(!t.contains("Save changes"), "{t}");
    assert!(t.contains("> EdgeSrf") && !t.contains("> E\n"), "{t}");
    assert!(
        t.contains("EdgeSrf: Create a surface from 2, 3 or 4 edge curves."),
        "{t}"
    );
}

/// #10: the help line, typed values, object names and Undo wording.
#[test]
fn console_matches_todays_transcript() {
    let mut a = app();
    box1(&mut a);
    typed(&mut a, "Undo\n");
    typed(&mut a, "Redo\n");
    let t = transcript(&a);
    let want = [
        "> Box",
        "Box: Draw a box. Two base corners then height.",
        "> 0,0,0",
        "> 2,2,0",
        "> 2",
        "Created Box1",
        "> Undo",
        "Undo: Reverse the most recent change.",
        "Undoing Box",
        "> Redo",
        "Redo: Re-apply the most recently undone change.",
        "Redoing Box",
    ];
    assert_eq!(t[t.len() - want.len()..], want, "{t:?}");
    typed(&mut a, "QA\n");
    assert_eq!(last(&a), "Unknown command: 'QA'  (type Help)");
    // A repeat prints the help line, not "> Box".
    let n = t.len() + 2;
    typed(&mut a, "\n");
    assert_eq!(
        transcript(&a)[n..].first().map(String::as_str),
        Some("Box: Draw a box. Two base corners then height."),
        "{:?}",
        transcript(&a)
    );
}

/// #10: Osnap, status and display toggles say what changed, as today's app does.
#[test]
fn toggles_report_like_today() {
    let mut a = app();
    let end = narwhal_host_snaps::Mode::ALL
        .iter()
        .position(|m| m.label() == "End")
        .unwrap();
    let on = a.osnap.enabled.contains(narwhal_host_snaps::Mode::ALL[end]);
    a.toggle_osnap_row(end);
    assert_eq!(last(&a), format!("End {}", if on { "off" } else { "on" }));
    a.mode_command("DisableOsnap");
    assert_eq!(last(&a), "Osnap is off");
    a.display_panel_mode("Wireframe");
    assert!(last(&a).ends_with(": Wireframe"), "{}", last(&a));
}

/// A Box height picked in the viewport is echoed as the raised point: the base's far
/// corner lifted by the height (today's "> w34.39,-28.23,28.73").
#[test]
fn box_height_pick_echoes_the_raised_point() {
    let mut a = app();
    typed(&mut a, "Box\n0,0,0\n2,2,0\n");
    let (x, y) = snap::project(a.scene.camera(), [2.0, 6.0, 0.0]).unwrap();
    a.click(x, y);
    let t = transcript(&a);
    assert_eq!(last(&a), "Created Box1", "{t:?}");
    let echo = &t[t.len() - 2];
    let (lo, hi) = geom::bounds(&a.scene.doc.objects[0].geometry).unwrap();
    let height = hi[2] - lo[2];
    assert!(height > 0.0);
    assert_eq!(
        echo,
        &format!("> {}", super::world_pick_text([2.0, 2.0, height])),
        "{t:?}"
    );
}
