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

/// #3: "E" completes to the first command in alphabetical prefix order, never Exit:
/// EdgeSrf in the measured app, EdgeContinuity (#1560) since it is a command.
#[test]
fn a_bare_e_runs_the_first_e_command_not_exit() {
    let mut a = app();
    box1(&mut a);
    typed(&mut a, "Zoom\n");
    assert!(transcript(&a).iter().any(|l| l == "Zoomed to extents"));
    typed(&mut a, "E\n");
    assert!(!a.exit_approved());
    let t = transcript(&a).join("\n");
    assert!(!t.contains("Save changes"), "{t}");
    assert!(
        t.contains("> EdgeContinuity") && !t.contains("> E\n"),
        "{t}"
    );
    assert!(
        t.contains("EdgeContinuity: Measure how two faces meet along an edge"),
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
    // Not "QA": that now fuzzy-matches EqualizeKnots (#1845).
    typed(&mut a, "QXZ\n");
    assert_eq!(last(&a), "Unknown command: 'QXZ'  (type Help)");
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

/// Every selection command with nothing selected prompts with today's exact text
/// (its first `objects_multi` step) and then runs on what was picked, never refusing
/// with "select objects first".
#[test]
fn selection_commands_prompt_for_objects_then_run() {
    for (name, prompt) in super::select_first::SELECT_FIRST {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, &format!("{name}\n"));
        let prompt = match *name {
            "ShrinkTrimmedSrfToEdge" => prompt.replace(':', " ( Direction=Both ):"),
            _ => prompt.to_string(),
        };
        assert_eq!(a.prompt(), prompt, "{name}: {:?}", transcript(&a));
        // Enter with nothing selected ends the command (release blocker: no command
        // may wait for Enter after Enter with nothing happening); start it again.
        typed(&mut a, "\n");
        assert_eq!(last(&a), format!("{name} cancelled"), "{name}");
        assert_eq!(a.prompt(), super::PROMPT, "{name}");
        typed(&mut a, &format!("{name}\n"));
        assert_eq!(a.prompt(), *prompt, "{name}");
        // A click picks the line; Enter runs the command on it.
        let (x, y) = snap::project(a.scene.camera(), [2.5, 0.0, 0.0]).unwrap();
        a.click(x, y);
        assert_eq!(a.scene.selected, vec![0], "{name}");
        let before = transcript(&a).len();
        typed(&mut a, "\n");
        assert_ne!(a.prompt(), *prompt, "{name}: still prompting");
        let after = transcript(&a)[before..].join("\n");
        assert!(!after.contains("select objects first"), "{name}: {after}");
        // A command new in this app (UnifyMeshNormals) has no measured help line.
        if let Some(help) = crate::help_lines::help_line(name) {
            assert!(
                !after.contains(&help),
                "{name}: help printed twice: {after}"
            );
        } else {
            assert_eq!(*name, "UnifyMeshNormals");
        }
        let ran = match *name {
            "Explode" => "not exploded",
            "What" => "named \"Line1\"",
            "SetObjectName" => "New object name ( AppendCounter=No ):",
            "EditText" => "not a text, leader or dimension",
            "DimRecenterText" => "1 object(s) that are not dimensions skipped",
            "TextMask" => "1 object(s) without a text to mask skipped",
            "ChangeLayer" => "Layer name or path",
            "SetLinetype" => "Linetype name ( ByLayer  ByParent  Continuous ):",
            "ChangeToCurrentLayer" => "Moved 1 object(s)",
            "Export" => "Export",
            "IGESExport" => {
                assert!(a.prompt().starts_with("IGES file name"));
                ""
            }
            "UnifyMeshNormals"
            | "CullDegenerateMeshFaces"
            | "RebuildMeshNormals"
            | "RebuildMesh"
            | "TriangulateMesh"
            | "SplitDisjointMesh" => "'Line1' is not a mesh; not changed",
            "ShrinkTrimmedSrf" | "ShrinkTrimmedSrfToEdge" => {
                "'Line1' is not a surface or polysurface; not changed"
            }
            "MeshRepair" => "'Line1' is not a mesh; not changed",
            "MeshIntersect" => "select two or more meshes; nothing added",
            "ConvertDots" => "select text dots; nothing changed",
            "SelBoundary" => "the boundary curve is not closed",
            "RemovePerFaceColors" => "'Line1' has no face colors; not changed",
            "RefreshShade" => "Refreshed the shading of 1 object",
            "MoveTargetToObjects" => "View target moved to 2.5,0,0",
            "Group" => "Grouped 1 objects as Group01",
            "Ungroup" => "Removed 0 group(s)",
            "UngroupAll" => "the selection is not in any group",
            "SetObjectDisplayMode" => "Display mode ( UseViewport ",
            "BringToFront" => "BringToFront: 1 object(s) changed",
            "SendToBack" => "SendToBack: 1 object(s) changed",
            "BringForward" => "BringForward: nothing to change",
            "SendBackward" => "SendBackward: nothing to change",
            "ClearDrawOrder" => "1 without a draw order skipped",
            "Isolate" | "IsolateLock" => "object(s) changed",
            "EditPtOn" => "EditPtOn: edit points on for 1 curve",
            "PtOffSelected" => "PtOffSelected: points off for 1 object",
            "RebuildUV" | "FitSrf" => "'Line1' is not a surface; nothing changed",
            // PointsOn says nothing; its points are checked below.
            "PointsOn" => "",
            _ => "Flipped 1 object",
        };
        assert!(after.contains(ran), "{name} did not run: {after}");
        if *name == "PointsOn" {
            assert_eq!(a.points_on.len(), 1, "PointsOn did not turn the points on");
        }
    }
    // Esc cancels by name; What then reports the typed object.
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n5,0,0\n");
    a.scene.selected.clear();
    typed(&mut a, "Explode\n\u{1b}");
    assert_eq!(last(&a), "Explode cancelled");
    assert_eq!(a.prompt(), "Command:");
    typed(&mut a, "What\nLine1\n\n");
    let t = transcript(&a).join("\n");
    assert!(t.contains("> Line1"), "{t}");
    assert!(!t.contains("select objects first"), "{t}");
}

/// Group and Ungroup with nothing selected ask for objects; Esc cancels and changes
/// nothing (no group, no Undo step).
#[test]
fn group_and_ungroup_ask_for_objects_and_esc_cancels() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n5,0,0\n");
    a.scene.selected.clear();
    a.sync();
    let groups = |a: &App| a.history.authority.as_ref().unwrap().doc.groups().len();
    let u = a.history.authority.as_ref().unwrap().doc.undo_count();
    typed(&mut a, "Group\n");
    assert_eq!(a.prompt(), "Select objects to group:");
    typed(&mut a, "\u{1b}");
    assert_eq!(last(&a), "Group cancelled");
    typed(&mut a, "Ungroup\n");
    assert_eq!(a.prompt(), "Select objects to ungroup:");
    typed(&mut a, "\u{1b}");
    assert_eq!(last(&a), "Ungroup cancelled");
    assert_eq!(a.prompt(), "Command:");
    assert_eq!(
        (
            groups(&a),
            a.history.authority.as_ref().unwrap().doc.undo_count()
        ),
        (0, u)
    );
}

/// Ungroup removes one level: grouping a group nests it, and Ungroup takes away only
/// the outer group (one Undo step); UngroupAll is what removes the nested one too.
#[test]
fn ungroup_removes_only_the_outermost_group() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n5,0,0\n");
    typed(&mut a, "Line\n0,1,0\n5,1,0\n");
    typed(&mut a, "Line\n0,2,0\n5,2,0\n");
    let member_groups = |a: &App, k: usize| {
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let id = narwhal_host_document::Id(a.scene.doc.objects[k].id);
        doc.object(id).unwrap().attributes.groups.len()
    };
    a.scene.selected = vec![0, 1];
    typed(&mut a, "Group\n");
    a.scene.selected = vec![0, 1, 2];
    typed(&mut a, "Group\n");
    assert_eq!(
        (member_groups(&a, 0), member_groups(&a, 2)),
        (2, 1),
        "{:?}",
        transcript(&a)
    );
    let u = a.history.authority.as_ref().unwrap().doc.undo_count();
    a.scene.selected = vec![0, 1, 2];
    typed(&mut a, "Ungroup\n");
    assert_eq!(last(&a), "Removed 1 group(s)");
    assert_eq!(
        a.history.authority.as_ref().unwrap().doc.undo_count(),
        u + 1,
        "one Undo step"
    );
    assert_eq!(
        (
            member_groups(&a, 0),
            member_groups(&a, 1),
            member_groups(&a, 2)
        ),
        (1, 1, 0),
        "the inner group survives"
    );
    a.scene.selected = vec![0];
    typed(&mut a, "Ungroup\n");
    assert_eq!((member_groups(&a, 0), member_groups(&a, 1)), (0, 0));
}

/// Fresh-eyes #8: an exact typed Options + Enter opens the Options window (a native
/// extra; today lacks the command), while Options stays out of the autocomplete list
/// like today's and OptionsExport shows its prompt on the prompt line.
#[test]
fn typed_options_opens_the_window_and_options_export_prompts_on_the_line() {
    let mut a = app();
    a.enable_chrome().unwrap();
    typed(&mut a, "Options");
    assert!(
        !a.hud.completions.iter().any(|n| n == "Options"),
        "{:?}",
        a.hud.completions
    );
    typed(&mut a, "\n");
    assert_eq!(a.hud.dialog.as_ref().map(|d| d.heading()), Some("Options"));
    typed(&mut a, "\u{1b}");
    assert!(a.hud.dialog.is_none());
    typed(&mut a, "OptionsExport\n");
    let t = transcript(&a);
    assert_eq!(a.prompt(), "Alias file path:", "{t:?}");
    assert!(!t.iter().any(|l| l == "Alias file path:"), "{t:?}");
    typed(&mut a, "\u{1b}");
    assert!(
        transcript(&a)
            .iter()
            .any(|l| l == "OptionsExport cancelled"),
        "{:?}",
        transcript(&a)
    );
}

/// Esc at an idle prompt keeps the typed text (today's cancel queues nothing with no
/// command running); with a command running, Esc cancels it and the text goes.
#[test]
fn idle_escape_keeps_typed_text_running_escape_clears_it() {
    let mut a = app();
    typed(&mut a, "Bo");
    typed(&mut a, "\u{1b}");
    assert_eq!(a.hud.cmd.text(), "Bo");
    typed(&mut a, "x");
    assert_eq!(a.hud.cmd.text(), "Box");
    a.hud.cmd.clear();
    typed(&mut a, "Line\n12");
    typed(&mut a, "\u{1b}");
    assert_eq!(a.hud.cmd.text(), "");
    assert!(a.runner.active_name().is_none());
    typed(&mut a, "SetSnap\nTo");
    typed(&mut a, "\u{1b}");
    assert_eq!(a.hud.cmd.text(), "", "a prompt running: Esc cancels it");
    assert!(a.nzc.is_none());
}

/// Fresh-eyes #14: the autocomplete list is today's -- exact-prefix rows, a blank
/// divider, then the fuzzy rows -- hangs from the top-left of the top-row panes, 260
/// wide in 16 px rows, draws over the side panels, and Down steps over the divider.
#[test]
fn autocomplete_list_is_today_s_rows_place_and_keys() {
    let mut a = app();
    a.enable_chrome().unwrap();
    a.resize(1600, 1000);
    typed(&mut a, "Bo");
    let rows = a.hud.completions.clone();
    let divider = rows.iter().position(String::is_empty).expect("a divider");
    assert_eq!(
        rows[..divider],
        [
            "Boolean2Objects",
            "BooleanDifference",
            "BooleanIntersection",
            "BooleanUnion",
            // Boss (#1461): a host-run command since c-cmds-25.
            "Boss",
            // Bounce (#1524): a host-run command since c-cmds-34.
            "Bounce",
            "BoundingBox",
            "Box",
            // BoxEdit (#1841).
            "BoxEdit"
        ]
    );
    assert!(
        rows[divider + 1..].iter().all(|n| {
            let l = n.to_lowercase();
            !l.starts_with("bo") && l.find('b').is_some_and(|i| l[i..].contains('o'))
        }),
        "{rows:?}"
    );
    let (w, h) = (1600u32, 1000u32);
    let ops = a.hud.encode(w, h, &mut super::tests::mono).unwrap();
    let list = narwhal_ui_paint_wgpu::decode_v4(&ops).unwrap();
    let p = a.hud.completion_popup().cloned().expect("drawn");
    let panes = &a.hud.marks.views;
    let top = panes
        .iter()
        .map(|(r, _)| r[1])
        .fold(f64::INFINITY, f64::min);
    let left = panes
        .iter()
        .map(|(r, _)| r[0])
        .fold(f64::INFINITY, f64::min);
    let bd = p
        .items
        .iter()
        .find(|i| i.kind == narwhal_ui_core::completion::ITEM_BACKDROP)
        .unwrap();
    assert_eq!((bd.rect[0], bd.rect[2] - bd.rect[0]), (left, 260.0));
    assert_eq!(bd.rect[3], h as f64 - top, "hangs from the panes' top");
    assert_eq!(p.visible_rows, 12);
    // The last text drawn is a completion row: the list is over every panel.
    let last_text = list.ops.iter().rev().find_map(|o| match o {
        narwhal_ui_paint_wgpu::PaintOp::Text { text, .. } => Some(text.clone()),
        _ => None,
    });
    assert!(rows.contains(&last_text.unwrap()), "list drawn last");
    use narwhal_ui_core::routing::Key;
    // From the first row, one Down per further row, one over the divider.
    for _ in 0..divider {
        a.key(Key::Down, 0, "");
        a.hud.encode(w, h, &mut super::tests::mono).unwrap();
    }
    assert_eq!(
        a.hud.selected_completion(),
        Some(rows[divider + 1].as_str())
    );
    a.key(Key::Up, 0, "");
    assert_eq!(a.hud.selected_completion(), Some("BoxEdit"));
}

/// MEASURED run6 cmdline_editing 12/13 (2560 x 1348, interface scale 1.3): today's
/// rows are 16 * 1.3 px with 13 * 1.3 px names, still 260 wide; "ci" lists today's
/// commands (CrvDeviation) and keeps native-only extras (SelCrossing) offered: native
/// extras are never dropped for parity.
#[test]
fn autocomplete_list_scales_rows_and_font_and_keeps_native_extras() {
    let mut a = app();
    a.enable_chrome().unwrap();
    a.resize(2560, 1348);
    a.hud.chrome_state.scale = 1.3;
    typed(&mut a, "ci");
    let rows = a.hud.completions.clone();
    assert!(rows.iter().any(|n| n == "CrvDeviation"), "{rows:?}");
    assert!(rows.iter().any(|n| n == "SelCrossing"), "{rows:?}");
    let (w, h) = (2560u32, 1348u32);
    let ops = a.hud.encode(w, h, &mut super::tests::mono).unwrap();
    let list = narwhal_ui_paint_wgpu::decode_v4(&ops).unwrap();
    let p = a.hud.completion_popup().cloned().expect("drawn");
    let row = p
        .items
        .iter()
        .find(|i| i.kind == narwhal_ui_core::completion::ITEM_ROW)
        .unwrap();
    assert!(
        ((row.rect[3] - row.rect[1]) - 16.0 * 1.3).abs() < 1e-6,
        "{:?}",
        row.rect
    );
    let bd = p
        .items
        .iter()
        .find(|i| i.kind == narwhal_ui_core::completion::ITEM_BACKDROP)
        .unwrap();
    assert_eq!(bd.rect[2] - bd.rect[0], 260.0);
    let size = list.ops.iter().rev().find_map(|o| match o {
        narwhal_ui_paint_wgpu::PaintOp::Text { size, text, .. } if rows.contains(text) => {
            Some(*size)
        }
        _ => None,
    });
    assert!((size.unwrap() as f64 - 13.0 * 1.3).abs() < 1e-3, "{size:?}");
}

/// QA console log (the parity harness's append-only stream) carries each line once, in
/// its final text: a typed "E" accepted as EdgeContinuity logs "> EdgeContinuity" (never
/// "> E"), and a Box height pick logs only the raised point (never the raw pick a second
/// time).
#[test]
fn qa_console_log_matches_the_final_transcript() {
    let mut a = app();
    a.hud.cmd.qa_record = true;
    typed(&mut a, "Box\n0,0,0\n2,2,0\n");
    let (x, y) = snap::project(a.scene.camera(), [2.0, 6.0, 0.0]).unwrap();
    a.click(x, y);
    typed(&mut a, "Zoom\nE\n");
    let t = transcript(&a);
    assert_eq!(a.hud.cmd.qa_emitted, t, "QA log must equal the transcript");
    assert!(t.iter().any(|l| l == "> EdgeContinuity"), "{t:?}");
}

/// The first pick of a transform command (Move/Copy/Mirror/Rotate/Scale) on a selected
/// box snaps to the box's corner with End, exactly like the later picks: today's app
/// records w0,0,0 from a cursor a few pixels off the corner (run5 transform/*, step 01).
#[test]
fn first_transform_pick_snaps_to_the_selected_box_corner() {
    for cmd in ["Move", "Copy", "Mirror", "Rotate", "Scale"] {
        let mut a = super::tests::four_views();
        a.scene.active = 0; // Top
        if !a.hud.flag("osnap") {
            a.hud.toggle("osnap"); // today's profile: Osnap on with End
        }
        typed(&mut a, "Box\n0,0,0\n20,20,0\n20\n");
        typed(&mut a, "SelAll\n");
        typed(&mut a, &format!("{cmd}\n"));
        let cam = a.scene.views[0].camera;
        let (x, y) = snap::project(&cam, [0.0, 0.0, 0.0]).unwrap();
        let (x, y) = (x + 2.0, y - 3.0);
        a.cursor(x, y);
        a.press_with(x, y, false, false);
        a.release(x, y);
        let t = transcript(&a);
        let want = format!("> {}", super::world_pick_text([0.0, 0.0, 0.0]));
        assert!(
            t.contains(&want),
            "{cmd}: {:?}",
            &t[t.len().saturating_sub(4)..]
        );
    }
}

/// MEASURED shortcut rows: Ctrl+G groups, Ctrl+Shift+G ungroups, Ctrl+H hides,
/// Ctrl+Alt+H shows, Ctrl+L locks, Ctrl+Alt+L unlocks; Ctrl+Alt+G is still Ghosted.
#[test]
fn group_hide_and_lock_shortcuts_run_their_commands() {
    use narwhal_ui_core::keymap_policy::{MOD_ALT, MOD_SHIFT};
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n5,0,0\n");
    typed(&mut a, "Line\n0,1,0\n5,1,0\n");
    let groups = |a: &App| a.history.authority.as_ref().unwrap().doc.groups().len();
    a.scene.selected = vec![0, 1];
    a.shortcut("G", MOD_CTRL).expect("Ctrl+G");
    assert_eq!(groups(&a), 1, "{:?}", transcript(&a));
    a.scene.selected = vec![0, 1];
    a.shortcut("G", MOD_CTRL | MOD_SHIFT).expect("Ctrl+Shift+G");
    assert_eq!(last(&a), "Removed 1 group(s)");
    a.scene.selected = vec![0];
    a.shortcut("H", MOD_CTRL).expect("Ctrl+H");
    assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", transcript(&a));
    a.shortcut("H", MOD_CTRL | MOD_ALT).expect("Ctrl+Alt+H");
    assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", transcript(&a));
    a.scene.selected = vec![1];
    a.shortcut("L", MOD_CTRL).expect("Ctrl+L");
    assert_eq!(a.scene.doc.locked.len(), 1, "{:?}", transcript(&a));
    a.shortcut("L", MOD_CTRL | MOD_ALT).expect("Ctrl+Alt+L");
    assert!(a.scene.doc.locked.is_empty(), "{:?}", transcript(&a));
    assert_eq!(
        input::native_shortcut("L", MOD_CTRL | MOD_SHIFT),
        Some("UnlockSelected")
    );
    assert_eq!(
        input::shortcut_command("G", MOD_CTRL | MOD_ALT),
        Some("SetDisplayMode Ghosted")
    );
}

/// The authority's object modes (0 normal, 1 hidden, 2 locked) in creation order.
fn modes(a: &App) -> Vec<u8> {
    let doc = &a.history.authority.as_ref().unwrap().doc;
    doc.object_ids()
        .iter()
        .map(|id| doc.object(*id).unwrap().attributes.mode)
        .collect()
}

/// Parity B33.1: a second Isolate adds to what Unisolate shows again (help Unisolate:
/// "shows all objects hidden by the Isolate command"), so nothing is stranded hidden.
#[test]
fn nested_isolate_then_unisolate_shows_every_hidden_object() {
    let mut a = app();
    for y in 0..3 {
        typed(&mut a, &format!("Line\n0,{y},0\n5,{y},0\n"));
    }
    a.scene.selected = vec![0, 1];
    typed(&mut a, "Isolate\n");
    assert_eq!(modes(&a), vec![0, 0, 1]);
    a.scene.selected = vec![0];
    typed(&mut a, "Isolate\n");
    assert_eq!(modes(&a), vec![0, 1, 1]);
    typed(&mut a, "Unisolate\n");
    assert_eq!(modes(&a), vec![0, 0, 0]);
}

/// Parity B33.2: Isolate / IsolateLock with nothing selected ask for the objects (help:
/// they act on the selected objects) instead of refusing; Enter runs, Esc cancels.
#[test]
fn isolate_with_nothing_selected_asks_for_objects() {
    let mut a = app();
    for y in 0..2 {
        typed(&mut a, &format!("Line\n0,{y},0\n5,{y},0\n"));
    }
    a.scene.selected.clear();
    a.sync();
    typed(&mut a, "IsolateLock\n");
    assert_eq!(a.prompt(), "Select objects to keep unlocked:");
    typed(&mut a, "\u{1b}");
    assert_eq!(last(&a), "IsolateLock cancelled");
    assert_eq!(modes(&a), vec![0, 0]);
    typed(&mut a, "Isolate\n");
    assert_eq!(a.prompt(), "Select objects to isolate:");
    a.scene.selected = vec![0];
    typed(&mut a, "\n");
    assert_eq!(modes(&a), vec![0, 1]);
}

/// Parity B33.3: CutPlane with nothing selected asks for the objects the planes pass
/// through (help step 1), not for "closed planar curves for the holes".
#[test]
fn cutplane_without_preselection_asks_for_objects() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n10,0,4\n");
    a.scene.selected.clear();
    a.sync();
    typed(&mut a, "CutPlane\n");
    assert_eq!(
        a.prompt(),
        "Select objects for the cutting planes. Press Enter when done"
    );
}
