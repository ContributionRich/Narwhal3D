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
    assert_eq!(a.prompt(), "Degree <1>:");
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
