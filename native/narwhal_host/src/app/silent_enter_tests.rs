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
        "Select curves and points to project ( Loose=No  DeleteInput=No  OutputLayer=Current  Direction=CPlaneZ ):"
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
        "Select curves and points to project ( Loose=Yes  DeleteInput=No  OutputLayer=Input  Direction=View ):"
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

/// ExtractPt and ExtractControlPolygon show their OutputLayer option (ExtractPt also
/// its SubCrv).
#[test]
fn extract_prompts_show_output_layer() {
    let a = started("", &[], "ExtractPt");
    assert_eq!(
        a.prompt(),
        "Select curves, surfaces, or meshes ( OutputLayer=Current  SubCrv ):"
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

/// Paraboloid in Focus mode reads the focal distance live at the end step: the prompt
/// line follows the cursor's point (replaced in place, not a line per motion), and an
/// end on the axis names none.
#[test]
fn paraboloid_focus_shows_live_focal_distance() {
    let mut a = started("", &[], "Paraboloid");
    typed(&mut a, "0,0,1\n0,0,5\n");
    assert_eq!(a.prompt(), "End of paraboloid:");
    let mut over = Vec::new();
    'find: for i in 1..40 {
        for j in 1..40 {
            let (x, y) = (
                a.width as f64 * i as f64 / 40.0,
                a.height as f64 * j as f64 / 40.0,
            );
            if let Some(s) = a.snapped(x, y) {
                over.push(((x, y), s.point));
                if over.len() == 2 {
                    break 'find;
                }
            }
        }
    }
    assert_eq!(over.len(), 2, "two viewport points");
    for ((x, y), q) in over {
        let lines = a.hud.cmd.transcript().len();
        a.cursor(x, y);
        let f = super::paraboloid::Shape::from_focus([0.0, 0.0, 1.0], [0.0, 0.0, 5.0], q)
            .map(|s| s.focal);
        let want = match f {
            Ok(f) => format!(
                "End of paraboloid, focus to vertex {}:",
                super::annot::fmt_num_for_tests(f)
            ),
            Err(_) => "End of paraboloid:".to_string(),
        };
        assert_eq!(a.prompt(), want, "at {q:?}");
        assert!(a.prompt().contains("focus to vertex"), "{q:?}");
        assert_eq!(a.hud.cmd.transcript().len(), lines, "replaced in place");
    }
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
            "Hatch, Enter accepts ( Pattern=Solid  Scale=1  Rotation=0  CombineRegions=No  \
             AllRegions=Yes ):"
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

/// Hatch AllRegions=No asks which regions to fill: a ring (square in a square) and a
/// separate square are two regions; a point inside the ring picks it (a second pick of
/// the same region drops it, a point in the hole picks nothing), and Enter hatches only
/// the picked region -- one hatch with the hole. `AllRegions` at the pick step takes
/// every region; Enter with none picked cancels and makes nothing.
#[test]
fn hatch_all_regions_no_picks_the_regions() {
    let sq = |x: f64, y: f64, r: f64| {
        format!(
            "Polyline\nw{},{},0\nw{},{},0\nw{},{},0\nw{},{},0\nC\n",
            x - r,
            y - r,
            x + r,
            y - r,
            x + r,
            y + r,
            x - r,
            y + r
        )
    };
    let setup = format!(
        "{}{}{}",
        sq(0.0, 0.0, 3.0),
        sq(0.0, 0.0, 1.0),
        sq(10.0, 0.0, 1.0)
    );
    let regions_prompt = "Select regions to fill. Press Enter when done ( AllRegions ):";
    // Pick the ring only.
    let mut a = started(&setup, &[0, 1, 2], "Hatch");
    typed(&mut a, "AllRegions=No\n");
    assert!(a.prompt().ends_with("AllRegions=No ):"), "{}", a.prompt());
    typed(&mut a, "\n");
    assert_eq!(a.prompt(), regions_prompt);
    typed(&mut a, "0,0,0\n");
    assert_eq!(a.hud.cmd.transcript().last().unwrap(), regions_prompt);
    assert!(a
        .hud
        .cmd
        .transcript()
        .iter()
        .any(|l| l == "Hatch: that point is in no region"));
    typed(&mut a, "2,0,0\n10,0,0\n10,0.5,0\n");
    assert_eq!(
        a.prompt(),
        "Select regions to fill (1 picked). Press Enter when done ( AllRegions ):"
    );
    typed(&mut a, "\n");
    let t = a.hud.cmd.transcript().join("\n");
    assert!(t.contains("Created 1 hatch(es)"), "{t}");
    assert_eq!(a.scene.doc.objects.len(), 4, "{t}");
    match &a.scene.doc.objects[3].geometry {
        crate::document::Geometry::Brep { faces, .. } => {
            assert_eq!(faces.len(), 1);
            assert_eq!(faces[0].inner_loops.len(), 1, "the ring keeps its hole");
        }
        g => panic!("{g:?}"),
    }
    // AllRegions at the pick step: every region.
    let mut b = started(&setup, &[0, 1, 2], "Hatch");
    typed(&mut b, "AllRegions\n\nAllRegions\n");
    let t = b.hud.cmd.transcript().join("\n");
    assert!(t.contains("Created 2 hatch(es)"), "{t}");
    // Nothing picked: cancelled, nothing made.
    let mut c = started(&setup, &[0, 1, 2], "Hatch");
    typed(&mut c, "AllRegions=No\n\n\n");
    let t = c.hud.cmd.transcript().join("\n");
    assert!(t.contains("Hatch cancelled: no region picked"), "{t}");
    assert_eq!(c.scene.doc.objects.len(), 3);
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
