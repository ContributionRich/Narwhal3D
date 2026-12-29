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
