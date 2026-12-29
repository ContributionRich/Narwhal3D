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
    assert_eq!(
        bar_after("Angle\n"),
        "Start of first line ( TwoObjects  SubCrv ):"
    );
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
}

/// Boolean2Objects lists its options and steps through the results (exact kernel).
#[cfg(feature = "exact")]
#[test]
fn boolean2objects_prompt_lists_its_options() {
    let mut a = app();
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

/// Radius/Diameter: a clicked `Units` leads to a length unit (it used to answer
/// "Unknown answer" because the click carries no value).
#[test]
fn radius_clicked_units_picks_a_unit() {
    let mut a = app();
    typed(&mut a, "Radius\n");
    assert!(a.prompt().contains("Units=ModelUnits"), "{}", a.prompt());
    // A clicked Units asks for the unit (`radius_units_click_asks_for_the_unit`); it
    // never answers "Unknown answer", and each pick from the list sticks.
    for unit in ["Micron", "Centimeter", "Decimeter"] {
        let from = a.hud.cmd.transcript().len();
        a.prompt_option_clicked("Units");
        a.prompt_option_clicked(unit);
        assert!(
            !a.hud.cmd.transcript()[from..]
                .iter()
                .any(|l| l.starts_with("Unknown")),
            "{:?}",
            &a.hud.cmd.transcript()[from..]
        );
        assert!(
            a.prompt().contains(&format!("Units={unit}")),
            "{}",
            a.prompt()
        );
    }
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
}

/// The newest history line that starts with `head`.
fn said_line(a: &App, head: &str) -> String {
    a.hud
        .cmd
        .transcript()
        .iter()
        .rev()
        .find(|l| l.starts_with(head))
        .cloned()
        .unwrap_or_else(|| panic!("no {head:?} in {:?}", a.hud.cmd.transcript()))
}

/// Length: Units converts the shown length; SubCrv measures the picked part only;
/// SelChain selects the connected curves and Enter measures them together.
#[test]
fn length_units_subcrv_and_selchain_work() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n10,0,0\n");
    typed(&mut a, "Line\n10,0,0\n10,5,0\n");
    typed(&mut a, "Line\n10,5,0\n0,5,0\n");
    typed(&mut a, "Line\n50,50,0\n60,50,0\n");
    a.scene.selected.clear();
    a.sync();
    let first = a.scene.doc.objects[0].id_string();
    // Units (model millimeters in a new document).
    typed(&mut a, &format!("Length\nUnits=Centimeter\n{first}\n"));
    let l = said_line(&a, "Length = ");
    assert!(l.starts_with("Length = 1 centimeters"), "{l}");
    typed(&mut a, "Length\nUnits=ModelUnits\n");
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    // SubCrv: the part from x=2 to x=8 is 6 long; the source is untouched.
    let n = a.scene.doc.objects.len();
    typed(&mut a, &format!("Length\nSubCrv\n{first}\n2,0,0\n8,0,0\n"));
    let l = said_line(&a, "Length = ");
    assert!(l.starts_with("Length = 6") && l.contains("(part of"), "{l}");
    assert_eq!(a.scene.doc.objects.len(), n);
    assert!(a.tooling.is_none());
    // SelChain: the three joined lines, not the far one.
    typed(&mut a, "Length\nSelChain\n");
    assert!(
        a.prompt()
            .starts_with("Select a curve of the chain ( ChainContinuity="),
        "{}",
        a.prompt()
    );
    typed(&mut a, &format!("{first}\n"));
    assert_eq!(a.scene.selected.len(), 3, "{:?}", a.hud.cmd.transcript());
    typed(&mut a, "\n");
    let l = said_line(&a, "Cumulative length = ");
    assert!(
        l.starts_with("Cumulative length = 25") && l.ends_with("for 3 curves"),
        "{l}"
    );
}

/// Distance Units converts the distance and its deltas.
#[test]
fn distance_units_convert_the_report() {
    let mut a = app();
    typed(&mut a, "Distance\nUnits=Centimeter\n0,0,0\n30,40,0\n");
    let l = said_line(&a, "Distance = ");
    assert_eq!(l, "Distance = 5.000 centimeters");
    let w = said_line(&a, "World angles");
    assert!(w.contains("dx = 3.000  dy = 4.000"), "{w}");
    typed(&mut a, "Distance\nUnits=Liter\n");
    assert!(last(&a).contains("volume unit"), "{}", last(&a));
    typed(&mut a, "Units=ModelUnits\n");
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
}

/// Angle SubCrv: the picked part's start and end are a line of the angle.
#[test]
fn angle_subcrv_gives_a_line() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n10,0,0\n");
    a.scene.selected.clear();
    a.sync();
    let line = a.scene.doc.objects[0].id_string();
    typed(&mut a, &format!("Angle\nSubCrv\n{line}\n2,0,0\n8,0,0\n"));
    assert!(
        a.prompt().starts_with("Start of second line ( SubCrv )"),
        "{}",
        a.prompt()
    );
    typed(&mut a, "0,0,0\n0,5,0\n");
    let l = said_line(&a, "Angle = ");
    assert!(l.starts_with("Angle = 90"), "{l}");
}
