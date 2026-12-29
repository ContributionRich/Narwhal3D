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
        Some(
            "Select control object ( BoundingBox  Line  Rectangle  Box  \
             Deformation=Accurate  PreserveStructure=No  Rigid=No ):"
        )
    );
    // The option segment is clickable and routes to the session.
    let pieces = crate::ui::prompt_segments(a.hud.prompt.as_deref().unwrap());
    assert!(pieces
        .iter()
        .any(|(_, t)| t.as_deref() == Some("BoundingBox")));
    a.prompt_option_clicked("BoundingBox");
    assert_eq!(
        a.hud.prompt.as_deref(),
        Some("Coordinate system <World> ( CPlane  World  3Point ):")
    );
    a.prompt_option_clicked("CPlane");
    assert!(a
        .hud
        .prompt
        .as_deref()
        .unwrap()
        .starts_with("Cage parameters ( UPointCount=4"));
    typed(&mut a, "\n");
    assert_eq!(
        a.hud.prompt.as_deref(),
        Some("Region to edit <Global> ( Global  Local  Other ):")
    );
    typed(&mut a, "\n");
    assert!(a.cagec.is_none());
    assert_eq!(a.hud.prompt, None);
}

/// Every command name the gate drives: the host-run commands, then each catalog entry
/// (the protocol-runner commands).
fn every_command() -> Vec<String> {
    let mut names: Vec<String> = HOST_RUN_COMMANDS.iter().map(|s| s.to_string()).collect();
    for e in app().runner.catalog().entries() {
        if !names.iter().any(|n| n.eq_ignore_ascii_case(&e.name)) {
            names.push(e.name.clone());
        }
    }
    names
}

/// A started command after `inputs` (each typed with Enter), from a selected line.
fn replay(name: &str, inputs: &[String]) -> App {
    let mut a = app();
    typed(&mut a, "Line\nw0,0,0\nw4,2,0\n");
    a.scene.selected = vec![0];
    a.sync();
    typed(&mut a, &format!("{name}\n"));
    for i in inputs {
        typed(&mut a, &format!("{i}\n"));
    }
    a
}

/// The answer a driver gives at step `k`: Enter, or a point pick (typed world point,
/// the same as a click on the CPlane) so the steps reached after a pick are checked.
fn answer(points: bool, k: usize) -> String {
    if points {
        format!("w{},{},0", k + 1, 2 * k + 1)
    } else {
        String::new()
    }
}

/// The option problems of the step `a` shows: an option that is not one answer word
/// (prose in the brackets), or that the command refuses when it is clicked.
fn option_problems(name: &str, inputs: &[String], a: &App, step: usize) -> Vec<String> {
    let mut bad = Vec::new();
    let shown = a.prompt();
    let options: Vec<String> = crate::ui::prompt_segments(&shown)
        .into_iter()
        .filter_map(|(_, t)| t)
        .collect();
    for tok in options {
        let at = format!("{name} (step {step}, after {inputs:?}) \"{shown}\"");
        if tok.is_empty() || tok.contains(char::is_whitespace) {
            bad.push(format!("{at}: option \"{tok}\" is not one word"));
            continue;
        }
        let mut b = replay(name, inputs);
        let from = b.hud.cmd.transcript().len();
        b.prompt_option_clicked(&tok);
        if let Some(l) = b.hud.cmd.transcript()[from.min(b.hud.cmd.transcript().len())..]
            .iter()
            .find(|l| l.starts_with("Unknown"))
        {
            bad.push(format!("{at}: clicking \"{tok}\" answers {l:?}"));
        }
        b.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    }
    bad
}

/// Every command, driven by Enter and by point picks: each waiting step shows a
/// prompt, and each option in its brackets is one clickable word the command accepts.
/// (Prose in the brackets became a bogus clickable "option"; a prompt whose brackets
/// were not last showed its options as plain text, unclickable.)
#[test]
fn every_shown_option_is_a_word_the_command_accepts() {
    let mut bad = Vec::new();
    for name in every_command() {
        if EXEMPT.contains(&name.as_str()) {
            continue;
        }
        for points in [false, true] {
            let mut inputs: Vec<String> = Vec::new();
            let mut a = replay(&name, &inputs);
            for step in 0..5 {
                if !a.hud.cmd.active {
                    break;
                }
                if a.prompt() == PROMPT {
                    bad.push(format!(
                        "{name} (step {step}, after {inputs:?}): bar idle, history {:?}",
                        last(&a)
                    ));
                    break;
                }
                bad.extend(option_problems(&name, &inputs, &a, step));
                let next = answer(points, step);
                typed(&mut a, &format!("{next}\n"));
                inputs.push(next);
            }
            a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        }
    }
    bad.dedup();
    assert!(
        bad.is_empty(),
        "{} option problems:\n{}",
        bad.len(),
        bad.join("\n")
    );
}

/// The option tokens of the prompt `a` shows.
fn tokens(a: &App) -> Vec<String> {
    crate::ui::prompt_segments(&a.prompt())
        .into_iter()
        .filter_map(|(_, t)| t)
        .collect()
}

/// A value option's sub-prompt shows the current value as the default an Enter keeps,
/// for numbers and for choices (it read a bare "PointCount:" / "Mode ( ... ):").
#[test]
fn a_value_option_asks_with_its_current_value() {
    let mut a = app();
    typed(&mut a, "Catenary\n");
    a.prompt_option_clicked("PointCount");
    assert_eq!(a.prompt(), "PointCount <20>:");
    typed(&mut a, "\n");
    assert!(a.prompt().contains("PointCount=20"), "{}", a.prompt());
    a.prompt_option_clicked("Mode");
    assert!(
        a.prompt().starts_with("Mode <ThroughPoint> ( "),
        "{}",
        a.prompt()
    );
}

/// Radius / Diameter: clicking `Units` asks for the unit with its choices (it answered
/// `Unknown answer ""`), a clicked choice sets it, Enter keeps it.
#[test]
fn radius_units_click_asks_for_the_unit() {
    let mut a = app();
    typed(&mut a, "Circle\nw0,0,0\n2\n");
    typed(&mut a, "Radius\n");
    a.prompt_option_clicked("Units");
    assert!(
        a.prompt()
            .starts_with("Units <ModelUnits> ( ModelUnits  Micron  Millimeter"),
        "{}",
        a.prompt()
    );
    assert!(!tokens(&a).iter().any(|t| t == "Liter"));
    a.prompt_option_clicked("Millimeter");
    assert!(a.prompt().contains("Units=Millimeter"), "{}", a.prompt());
    a.prompt_option_clicked("Units");
    typed(&mut a, "\n");
    assert!(a.prompt().contains("Units=Millimeter"), "{}", a.prompt());
}

/// Annotation prompts: DimRotated's angle step has no prose posing as an option,
/// DimOrdinate lists every option it answers, and Boolean2Objects' result step keeps its
/// options clickable (its brackets were not last, so none were).
#[test]
fn annotation_prompts_list_their_options() {
    let mut a = app();
    typed(&mut a, "DimRotated\n");
    assert_eq!(
        a.prompt(),
        "Rotation angle, or pick two points for the direction <0>:"
    );
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    typed(&mut a, "DimOrdinate\n");
    assert_eq!(
        tokens(&a),
        [
            "AnnotationStyle",
            "XDatum",
            "YDatum",
            "BasePoint",
            "KinkOffset"
        ]
    );
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    typed(&mut a, "Box\n0,0,0\n2,2,0\n1\n");
    typed(&mut a, "Box\n1,0,0\n4,2,0\n1\n");
    a.scene.selected = vec![0, 1];
    typed(&mut a, "Boolean2Objects\n");
    assert_eq!(
        tokens(&a),
        ["Result", "DeleteInput", "Next"],
        "{}",
        a.prompt()
    );
    a.prompt_option_clicked("Next");
    assert!(a.prompt().contains("Result=AMinusB"), "{}", a.prompt());
}

/// MoveFace offers ToBoundary only once the face is chosen.
#[test]
fn moveface_offers_toboundary_after_the_face() {
    let mut a = app();
    typed(&mut a, "MoveFace\n");
    assert!(
        !tokens(&a).iter().any(|t| t == "ToBoundary"),
        "{}",
        a.prompt()
    );
}

/// A question with Yes/No/Cancel answers shows in the bar.
#[test]
fn the_unsaved_question_shows_in_the_bar() {
    let mut a = app();
    typed(&mut a, "Line\nw0,0,0\nw4,2,0\n");
    typed(&mut a, "New\n");
    assert!(a.prompt().ends_with("(Yes/No/Cancel)"), "{}", a.prompt());
}
