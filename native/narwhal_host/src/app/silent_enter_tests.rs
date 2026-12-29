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
            if let Some(f) = run_together_option(&a.prompt()) {
                bad.push(format!(
                    "{name} (selection={with_object}, step {step}): options run together \
                     in one clickable field {f:?}"
                ));
            }
            typed(&mut a, "\n");
        }
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    }
    bad
}

/// A clickable option field holding several options (they must be two-space
/// separated, or a click answers all of them as one token).
fn run_together_option(prompt: &str) -> Option<String> {
    crate::ui::prompt_segments(prompt)
        .into_iter()
        .filter(|(_, t)| t.is_some())
        .map(|(f, _)| f)
        .find(|f| f.matches('=').count() > 1)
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

/// The prompt-bar text after typing `input` (each line one answer).
fn bar_after(input: &str) -> String {
    let mut a = app();
    typed(&mut a, input);
    a.prompt()
}

/// Measure/analysis steps list every option they accept, with its current value
/// (the options were accepted when typed but missing from the prompt).
#[test]
fn measure_and_analysis_prompts_list_their_options() {
    let area = bar_after("Area\n");
    assert!(
        area.ends_with("area calculation ( Units=ModelUnits ):"),
        "{area}"
    );
    assert_eq!(bar_after("Volume\n"), "Solid ( Units=ModelUnits ):");
    assert_eq!(
        bar_after("BoundingBox\n"),
        "Select objects ( CoordinateSystem=CPlane  Cumulative=Yes  Output=Solids ):"
    );
    assert_eq!(bar_after("Angle\n"), "Start of first line ( TwoObjects ):");
    assert_eq!(
        bar_after("Intersect\n"),
        "Select objects to intersect ( InfinitePlane=No  SubCrv ):"
    );
    assert_eq!(
        bar_after("Project\n"),
        "Object ( Direction=CPlaneZ  DeleteInput=No  Loose=No  OutputLayer=Current ):"
    );
}

/// Clicking a shown option (the bare name) toggles it or opens its value step; it is
/// never taken as an object name.
#[test]
fn clicked_measure_options_change_their_value() {
    let mut a = app();
    typed(&mut a, "BoundingBox\n");
    a.prompt_option_clicked("CoordinateSystem");
    a.prompt_option_clicked("Cumulative");
    a.prompt_option_clicked("Output");
    assert_eq!(
        a.prompt(),
        "Select objects ( CoordinateSystem=World  Cumulative=No  Output=Curves ):"
    );
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");

    let mut a = app();
    typed(&mut a, "Volume\n");
    a.prompt_option_clicked("Units");
    assert!(
        a.prompt()
            .starts_with("Units <ModelUnits> ( ModelUnits  Micron"),
        "{}",
        a.prompt()
    );
    a.prompt_option_clicked("Liter");
    assert_eq!(a.prompt(), "Solid ( Units=Liter ):");
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    // Area offers no Liter (a volume unit).
    let mut a = app();
    typed(&mut a, "Area\nUnits\n");
    assert!(!a.prompt().contains("Liter"), "{}", a.prompt());
    typed(&mut a, "\n");
    assert!(
        a.prompt().ends_with("( Units=ModelUnits ):"),
        "{}",
        a.prompt()
    );
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");

    let mut a = app();
    typed(&mut a, "Hydrostatics\n");
    a.prompt_option_clicked("WaterLineElevation");
    assert_eq!(a.prompt(), "WaterLineElevation <0>:");
    typed(&mut a, "2.5\n");
    a.prompt_option_clicked("Symmetric");
    a.prompt_option_clicked("Longitude");
    assert_eq!(
        a.prompt(),
        "Select surface or polysurface for hydrostatics ( WaterLineElevation=2.5  \
         Symmetric=Yes  Longitude=Y ):"
    );
    // Sticky options: put them back for the other tests on this thread.
    typed(&mut a, "WaterLineElevation=0\nSymmetric=No\nLongitude=X\n");
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");

    let mut a = app();
    typed(&mut a, "Project\n");
    a.prompt_option_clicked("Direction");
    a.prompt_option_clicked("Loose");
    a.prompt_option_clicked("OutputLayer");
    assert_eq!(
        a.prompt(),
        "Output layer <Current> ( Current  Input  TargetObject ):"
    );
    a.prompt_option_clicked("Input");
    assert_eq!(
        a.prompt(),
        "Object ( Direction=View  DeleteInput=No  Loose=Yes  OutputLayer=Input ):"
    );
    typed(&mut a, "Direction=CPlaneZ\n");
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
}

/// Steps reached after a point pick (not only after Enter) show their prompt too.
#[test]
fn steps_after_a_point_pick_are_not_silent() {
    let mut bad = Vec::new();
    for name in [
        "Distance",
        "Angle",
        "Length",
        "Area",
        "Volume",
        "BoundingBox",
        "Domain",
    ] {
        let mut a = app();
        typed(&mut a, &format!("{name}\n"));
        for step in 0..5 {
            let waiting = a.hud.cmd.active && a.runner.active_name().is_none();
            if !waiting {
                break;
            }
            if a.prompt() == PROMPT {
                bad.push(format!(
                    "{name} step {step}: bar idle, history {:?}",
                    last(&a)
                ));
                break;
            }
            let pt = format!("{},{},0\n", step + 1, 2 * step + 1);
            typed(&mut a, &pt);
        }
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    }
    assert!(
        bad.is_empty(),
        "silent steps after a pick:\n{}",
        bad.join("\n")
    );
}

/// Radius/Diameter: a clicked `Units` steps to the next length unit (it used to answer
/// "Unknown answer" because the click carries no value).
#[test]
fn radius_clicked_units_steps_to_the_next_unit() {
    let mut a = app();
    typed(&mut a, "Radius\n");
    assert!(a.prompt().contains("Units=ModelUnits"), "{}", a.prompt());
    a.prompt_option_clicked("Units");
    assert!(a.prompt().contains("Units=Micron"), "{}", a.prompt());
    a.prompt_option_clicked("Units");
    a.prompt_option_clicked("Units");
    assert!(a.prompt().contains("Units=Centimeter"), "{}", a.prompt());
    a.prompt_option_clicked("Units");
    // Liter (a volume unit) is skipped.
    assert!(a.prompt().contains("Units=Decimeter"), "{}", a.prompt());
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
}
