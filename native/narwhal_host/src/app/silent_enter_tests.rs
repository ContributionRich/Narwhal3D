// SPDX-License-Identifier: GPL-3.0-or-later
//! Silent-Enter audit (owner bug before v0.5): while a command waits for input, the
//! prompt bar must show that step's prompt (with its options clickable), never the idle
//! "Command:". Host sessions used to post their prompt only into the history, so the
//! bar read "Command:" and the user "just hit Enter till something happens".
use super::tests::{app, last, typed};
use super::*;

/// The prompt-bar text of every waiting step a command shows, from an empty document
/// and from a selected line, following up to `steps` Enters. Returns the steps whose
/// bar read the idle prompt while the command still waited.
fn silent_steps(name: &str, steps: usize) -> Vec<String> {
    let mut bad = Vec::new();
    for with_object in [false, true] {
        let mut a = app();
        if with_object {
            typed(&mut a, "Line\nw0,0,0\nw4,2,0\n");
            a.scene.selected = vec![0];
            a.sync();
        }
        typed(&mut a, &format!("{name}\n"));
        for step in 0..steps {
            let waiting = a.hud.cmd.active && a.runner.active_name().is_none();
            if !waiting {
                break;
            }
            if a.prompt() == PROMPT {
                bad.push(format!(
                    "{name} (selection={with_object}, step {step}): bar idle, history {:?}",
                    last(&a)
                ));
                break;
            }
            typed(&mut a, "\n");
        }
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    }
    bad
}

const EXEMPT: &[&str] = &[];

/// Every host-run command: no waiting step leaves the bar idle.
#[test]
fn no_host_command_waits_behind_an_idle_prompt() {
    let mut bad = Vec::new();
    for n in HOST_RUN_COMMANDS {
        if !EXEMPT.contains(&n) {
            bad.extend(silent_steps(n, 6));
        }
    }
    assert!(bad.is_empty(), "silent steps:\n{}", bad.join("\n"));
}

/// CageEdit shows each step in the bar and a clicked option answers it.
#[test]
fn cageedit_steps_show_in_the_bar_and_options_click() {
    let mut a = app();
    typed(&mut a, "Line\nw0,0,0\nw4,2,0\n");
    a.scene.selected = vec![0];
    a.sync();
    typed(&mut a, "CageEdit\n");
    assert_eq!(
        a.hud.prompt.as_deref(),
        Some("Select control object ( BoundingBox  Line  Rectangle  Box ):")
    );
    // The option segment is clickable and routes to the session.
    let pieces = crate::ui::prompt_segments(a.hud.prompt.as_deref().unwrap());
    assert!(pieces
        .iter()
        .any(|(_, t)| t.as_deref() == Some("BoundingBox")));
    a.prompt_option_clicked("BoundingBox");
    assert_eq!(
        a.hud.prompt.as_deref(),
        Some("Coordinate system <World> ( CPlane  World ):")
    );
    a.prompt_option_clicked("CPlane");
    assert!(a
        .hud
        .prompt
        .as_deref()
        .unwrap()
        .starts_with("Cage parameters ( XPointCount=4"));
    typed(&mut a, "\n");
    assert_eq!(
        a.hud.prompt.as_deref(),
        Some("Region to edit <Global> ( Global ):")
    );
    typed(&mut a, "\n");
    assert!(a.cagec.is_none());
    assert_eq!(a.hud.prompt, None);
}

/// The group/property and build commands (audit batches B3 and B4).
const B3_B4: &[&str] = &[
    "AddToGroup",
    "RemoveFromGroup",
    "SetGroupName",
    "ChangeLayer",
    "SetObjectName",
    "SelColor",
    "Select",
    "ClearUndo",
    "ChangeDegree",
    "ReducePolyline",
    "Rebuild",
    "ExtractControlPolygon",
    "ExtractPt",
    "Hatch",
    "Boolean2Objects",
    "Paraboloid",
];

/// Starting documents: empty, a selected line, a selected closed polyline, two
/// selected overlapping boxes.
const SETUPS: [(&str, &[u32]); 4] = [
    ("", &[]),
    ("Line\nw0,0,0\nw4,2,0\n", &[0]),
    ("Polyline\nw0,0,0\nw1,0,0\nw1,1,0\nw0,1,0\nC\n", &[0]),
    ("Box\nw0,0,0\nw4,4,0\n4\nBox\nw2,2,0\nw6,6,0\n4\n", &[0, 1]),
];

fn started(setup: &str, sel: &[u32], name: &str) -> App {
    let mut a = app();
    typed(&mut a, setup);
    a.scene.selected = sel.to_vec();
    a.sync();
    typed(&mut a, &format!("{name}\n"));
    a
}

fn waiting(a: &App) -> bool {
    a.hud.cmd.active && a.runner.active_name().is_none()
}

/// Steps reached by viewport clicks (point picks and object picks) show their prompt
/// too: the gate above drives only Enter.
#[test]
fn b3_b4_steps_after_clicks_show_their_prompt() {
    let mut bad = Vec::new();
    for name in B3_B4 {
        for (setup, sel) in SETUPS {
            let mut a = started(setup, sel, name);
            for step in 0..6 {
                if !waiting(&a) {
                    break;
                }
                if a.prompt() == PROMPT {
                    bad.push(format!(
                        "{name} ({setup:?}, click {step}): bar idle, {:?}",
                        last(&a)
                    ));
                    break;
                }
                // Off the objects' middles (and the gumball), on the boxes' faces.
                let p = [0.5 + step as f64, 0.25 + 0.5 * step as f64, 0.0];
                let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
                a.click(x, y);
                a.hud
                    .encode(super::tests::W, super::tests::H, &mut super::tests::mono)
                    .unwrap();
            }
        }
    }
    assert!(
        bad.is_empty(),
        "silent steps after clicks:\n{}",
        bad.join("\n")
    );
}

/// Enter always ends these commands within a few presses: never "hit Enter till
/// something happens" with the same prompt coming back.
#[test]
fn b3_b4_enter_never_repeats_the_same_prompt() {
    let mut bad = Vec::new();
    for name in B3_B4 {
        for (setup, sel) in SETUPS {
            let mut a = started(setup, sel, name);
            for _ in 0..3 {
                if !waiting(&a) {
                    break;
                }
                let before = a.prompt();
                typed(&mut a, "\n");
                if waiting(&a) && a.prompt() == before {
                    bad.push(format!(
                        "{name} ({setup:?}): Enter left {before:?}, {:?}",
                        last(&a)
                    ));
                    break;
                }
            }
            if waiting(&a) {
                bad.push(format!(
                    "{name} ({setup:?}): still waiting after 3 Enters: {:?}",
                    a.prompt()
                ));
            }
        }
    }
    assert!(bad.is_empty(), "Enter loops:\n{}", bad.join("\n"));
}

/// ChangeDegree names its default (the curve's degree) and Enter takes it.
#[test]
fn changedegree_shows_and_takes_the_current_degree() {
    let mut a = started(SETUPS[1].0, SETUPS[1].1, "ChangeDegree");
    assert_eq!(a.prompt(), "Degree <1> ( Deformable=No ):");
    typed(&mut a, "\n");
    assert!(last(&a).contains("already degree 1"), "{:?}", last(&a));
    assert!(!waiting(&a));
    let mut a = started(SETUPS[1].0, SETUPS[1].1, "ChangeDegree");
    typed(&mut a, "3\n");
    match &a.scene.doc.objects.last().unwrap().geometry {
        crate::document::Geometry::Curve(c) => assert_eq!(c.order, 4),
        g => panic!("{g:?}"),
    }
}

/// SelColor's Enter leaves the bar idle at once (it used to keep the stale prompt).
#[test]
fn selcolor_enter_cancels_in_one_press() {
    let mut a = started("", &[], "SelColor");
    typed(&mut a, "\n");
    assert_eq!(last(&a), "SelColor: cancelled");
    assert!(!a.hud.cmd.active);
    assert_eq!(a.prompt(), PROMPT);
}

fn names(a: &App) -> Vec<String> {
    let d = &a.history.authority.as_ref().unwrap().doc;
    d.object_ids()
        .iter()
        .map(|id| d.object(*id).unwrap().attributes.name.clone())
        .collect()
}

/// SetObjectName shows AppendCounter; Yes numbers the names ("abc 1", "abc 2").
#[test]
fn setobjectname_append_counter() {
    let mut a = app();
    typed(&mut a, "Line\nw0,0,0\nw4,2,0\nLine\nw0,5,0\nw4,5,0\n");
    a.scene.selected = vec![0, 1];
    a.sync();
    typed(&mut a, "SetObjectName\n");
    assert_eq!(a.prompt(), "New object name ( AppendCounter=No ):");
    a.prompt_option_clicked("AppendCounter");
    assert_eq!(a.prompt(), "New object name ( AppendCounter=Yes ):");
    typed(&mut a, "abc\n");
    assert_eq!(names(&a), vec!["abc 1", "abc 2"]);
}

/// A click while a typed answer is pending never grabs the gumball behind it.
#[test]
fn click_at_a_typed_prompt_does_not_grab_the_gumball() {
    let mut a = started(SETUPS[1].0, SETUPS[1].1, "SetObjectName");
    let before = a.prompt();
    // The gumball sits at the selection's centre.
    for p in [[2.0, 1.0, 0.0], [2.0, 0.5, 0.0], [3.0, 1.0, 0.0]] {
        let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
        a.click(x, y);
        assert!(a.gum.is_none());
        assert_eq!(a.prompt(), before);
    }
    let t = a.hud.cmd.transcript().join("\n");
    assert!(!t.contains("Gumball"), "{t}");
}

/// ExtractControlPolygon on solids: a mesh of every face's control net.
#[test]
fn extract_control_polygon_of_solids_makes_net_meshes() {
    let a = started(SETUPS[3].0, SETUPS[3].1, "ExtractControlPolygon");
    assert!(
        last(&a).contains("created 2 mesh(es)"),
        "{:?}",
        a.hud.cmd.transcript()
    );
    let n = a.scene.doc.objects.len();
    match &a.scene.doc.objects[n - 1].geometry {
        crate::document::Geometry::Mesh { triangles, .. } => assert!(triangles.len() >= 12),
        g => panic!("{g:?}"),
    }
}

/// ExtractPt and ExtractControlPolygon show their OutputLayer option.
#[test]
fn extract_prompts_show_output_layer() {
    let a = started("", &[], "ExtractPt");
    assert_eq!(
        a.prompt(),
        "Select curves, surfaces, or meshes ( OutputLayer=Current ):"
    );
    let a = started("", &[], "ExtractControlPolygon");
    assert_eq!(
        a.prompt(),
        "Select curves or surfaces ( OutputLayer=Current ):"
    );
}

/// ReducePolyline Copy=Yes adds the reduced polyline and keeps the input.
#[test]
fn reducepolyline_copy_keeps_the_input() {
    let s = "Polyline\nw0,0,0\nw1,0,0\nw2,0,0\nw2,2,0\n\n";
    let mut a = started(s, &[0], "ReducePolyline");
    assert_eq!(a.prompt(), "Tolerance <0.01> ( Copy=No ):");
    typed(&mut a, "Copy\n");
    assert_eq!(a.prompt(), "Tolerance <0.01> ( Copy=Yes ):");
    typed(&mut a, "\n");
    assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
    let cvs = |k: usize| match &a.scene.doc.objects[k].geometry {
        crate::document::Geometry::Curve(c) => c.cvs.len() / 4,
        g => panic!("{g:?}"),
    };
    assert_eq!((cvs(0), cvs(1)), (4, 3));
}

/// ChangeDegree Deformable=Yes: simple interior knots at the new degree.
#[test]
fn changedegree_deformable() {
    let s = "Polyline\nw0,0,0\nw1,0,0\nw2,1,0\nw3,0,0\nw4,0,0\n\n";
    let mut a = started(s, &[0], "ChangeDegree");
    assert_eq!(a.prompt(), "Degree <1> ( Deformable=No ):");
    typed(&mut a, "Deformable\n");
    assert_eq!(a.prompt(), "Degree <1> ( Deformable=Yes ):");
    typed(&mut a, "3\n");
    match &a.scene.doc.objects[0].geometry {
        crate::document::Geometry::Curve(c) => {
            assert_eq!(c.order, 4);
            assert_eq!(c.cvs.len() / 4, 5);
            // Simple interior knots: no interior knot repeats.
            let inner = &c.knots[3..c.knots.len() - 3];
            assert!(inner.windows(2).all(|w| w[1] > w[0]), "{:?}", c.knots);
        }
        g => panic!("{g:?}"),
    }
}

/// Paraboloid in Vertex mode names the focal distance at the end step.
#[test]
fn paraboloid_vertex_shows_focal_distance() {
    let mut a = started("", &[], "Paraboloid");
    typed(&mut a, "Vertex\n0,0,0\n0,0,2\n");
    assert_eq!(a.prompt(), "End of paraboloid, focus to vertex 2:");
}

/// Hatch: options shown; regions by containment (two disjoint squares -> two
/// hatches; CombineRegions=Yes -> one); hatches are drawn.
#[test]
fn hatch_options_regions_and_display() {
    let sq = |x: f64| {
        format!(
            "Polyline\nw{x},0,0\nw{},0,0\nw{},1,0\nw{x},1,0\nC\n",
            x + 1.0,
            x + 1.0
        )
    };
    for (combine, want) in [(false, 2usize), (true, 1)] {
        let setup = format!("{}{}", sq(0.0), sq(5.0));
        let mut a = started(&setup, &[0, 1], "Hatch");
        assert_eq!(
            a.prompt(),
            "Hatch, Enter accepts ( Pattern=Solid  Scale=1  Rotation=0  CombineRegions=No ):"
        );
        if combine {
            a.prompt_option_clicked("CombineRegions");
        }
        typed(&mut a, "Scale=2\n\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains(&format!("Created {want} hatch(es)")), "{t}");
        assert!(!t.contains("Not drawn"), "{t}");
        let drawn = a.scene.doc.objects.len() - 2;
        assert_eq!(drawn, want, "{t}");
        let last = a.scene.doc.objects.last().unwrap();
        match &last.geometry {
            crate::document::Geometry::Brep { faces, .. } => {
                assert_eq!(faces.len(), 2 / want, "one face per region")
            }
            g => panic!("{g:?}"),
        }
    }
}

/// RemoveFromGroup shows its Copy option at both steps.
#[test]
fn removefromgroup_shows_copy() {
    let mut a = started("", &[], "RemoveFromGroup");
    assert_eq!(a.prompt(), "Select group or type its name ( Copy=No ):");
    a.prompt_option_clicked("Copy");
    assert_eq!(a.prompt(), "Select group or type its name ( Copy=Yes ):");
    let a = started(SETUPS[1].0, SETUPS[1].1, "RemoveFromGroup");
    assert_eq!(
        a.prompt(),
        "Select objects to remove from group ( Copy=No ):"
    );
}
