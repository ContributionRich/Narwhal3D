// SPDX-License-Identifier: GPL-3.0-or-later
//! Owner bug 2026-12-30: Sweep1 took the rail picked at "Select rail:" as a
//! cross-section too, so the sweep could never complete. A later selection step of
//! a multi-step command must never re-take (by click, Enter-preselection or typed
//! name) an object an earlier step already took, and must still complete.
use super::tests::{app, typed};
use super::*;

fn click(a: &mut App, p: P3) {
    let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
    a.click(x, y);
}

/// One step's pick: a click, plus Enter when the click only joined a set.
fn pick(a: &mut App, p: P3) {
    let before = a.prompt();
    click(a, p);
    if a.prompt() == before && a.runner.step_kind() == Some(StepKind::ObjectsMulti) {
        typed(a, "\n");
    }
}

fn said(a: &App) -> String {
    a.hud.cmd.transcript().join("\n")
}

const REFUSED: &str = "already selected for an earlier prompt";

/// Five lines: L0 the x axis, L1 a short cross line at x=0, L2 parallel to
/// L0 at y=5, L4 a cross line through the middle of L0. Click points sit on one line only.
const L0: P3 = [2.5, 0.0, 0.0];
const L1: P3 = [0.0, 0.7, 0.0];
const L2: P3 = [5.0, 5.0, 0.0];
const L4: P3 = [5.0, 0.7, 0.0];

fn four_lines() -> App {
    let mut a = app();
    typed(
        &mut a,
        "Line\n0,0,0\n10,0,0\nLine\n0,-1,0\n0,1,0\nLine\n0,5,0\n10,5,0\nLine\n10,-1,0\n10,1,0\nLine\n5,-1,0\n5,1,0\n",
    );
    assert_eq!(a.scene.doc.objects.len(), 5, "{}", said(&a));
    a.scene.selected.clear();
    a.sync();
    a
}

/// Every multi-step pick command driven with the same object at two selection steps:
/// (command, clicks of earlier steps, clicks that complete the later step, whether
/// these lines make a valid input so the command must also complete). The rows are
/// the commands the diagnostic below finds reaching a second selection step.
type Row = (&'static str, &'static [P3], &'static [P3], bool);
const TABLE: &[Row] = &[
    ("Sweep1", &[L0], &[L1], true),
    ("Sweep2", &[L0, L2], &[L1], true),
    ("Split", &[L0], &[L4], true),
    ("WireCut", &[L0], &[L1], false),
    ("BooleanDifference", &[L0], &[L1], false),
    ("BooleanIntersection", &[L0], &[L1], false),
    ("BooleanSplit", &[L0], &[L1], false),
    ("ExtrudeSrfAlongCrv", &[L0], &[L1], false),
    ("Pull", &[L0], &[L1], false),
];

/// Step 1 takes `first`; at the next selection step clicking the same object is
/// refused, Enter does not take it as preselection, and the step still completes.
fn drive(cmd: &str, first: &[P3], rest: &[P3], completes: bool) -> Result<(), String> {
    let mut a = four_lines();
    let n = a.scene.doc.objects.len();
    typed(&mut a, &format!("{cmd}\n"));
    for p in first {
        pick(&mut a, *p);
    }
    if !matches!(
        a.runner.step_kind(),
        Some(StepKind::Objects | StepKind::ObjectsMulti)
    ) {
        return Err(format!(
            "{cmd}: not at a later selection step: {}",
            said(&a)
        ));
    }
    let used = a.runner.consumed_picks();
    if used.is_empty() {
        return Err(format!("{cmd}: nothing recorded as taken: {}", said(&a)));
    }
    if a.runner.selection.iter().any(|s| used.contains(s)) {
        return Err(format!("{cmd}: earlier pick left as preselection"));
    }
    click(&mut a, first[0]);
    if !said(&a).contains(REFUSED) {
        return Err(format!("{cmd}: re-click not refused: {}", said(&a)));
    }
    if a.runner.selection.iter().any(|s| used.contains(s)) {
        return Err(format!("{cmd}: re-click entered the set"));
    }
    if !completes {
        return Ok(());
    }
    for p in rest {
        click(&mut a, *p);
    }
    typed(&mut a, "\n");
    for _ in 0..4 {
        super::boolean_bg_tests::wait(&mut a);
        if a.runner.active_name().is_none() {
            break;
        }
        typed(&mut a, "\n");
    }
    if a.scene.doc.objects.len() <= n {
        return Err(format!("{cmd}: did not complete: {}", said(&a)));
    }
    Ok(())
}

#[test]
fn later_pick_steps_refuse_objects_taken_earlier_and_still_complete() {
    let bad: Vec<String> = TABLE
        .iter()
        .filter_map(|(c, f, r, done)| drive(c, f, r, *done).err())
        .collect();
    assert!(bad.is_empty(), "{}", bad.join("\n\n"));
}

/// Diagnostic sweep: which commands reach a second selection step after one click.
#[test]
#[ignore]
fn diag_multi_step_pick_commands() {
    for cmd in HOST_RUN_COMMANDS.iter().chain(DIAG.iter()) {
        let mut a = four_lines();
        typed(&mut a, &format!("{cmd}\n"));
        let k0 = a.runner.step_kind();
        pick(&mut a, L0);
        let k1 = a.runner.step_kind();
        if [k0, k1]
            .iter()
            .all(|k| matches!(k, Some(StepKind::Objects | StepKind::ObjectsMulti)))
        {
            click(&mut a, L0);
            eprintln!(
                "DIAG {cmd} | {:?} | {}",
                a.runner.active_name(),
                a.hud
                    .cmd
                    .transcript()
                    .iter()
                    .rev()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" || ")
            );
        }
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    }
}

const DIAG: &[&str] = &[
    "Sweep1",
    "Sweep2",
    "Loft",
    "NetworkSrf",
    "ExtrudeCrvAlongCrv",
    "Pipe",
    "RailRevolve",
    "FlowAlongSrf",
    "Split",
    "Trim",
    "BooleanUnion",
    "BooleanDifference",
    "BooleanIntersection",
    "BooleanSplit",
    "MeshBooleanDifference",
    "MeshBooleanIntersection",
    "MeshBooleanSplit",
    "CurveBoolean",
    "Revolve",
    "ExtrudeSrfAlongCrv",
    "Flow",
    "OrientOnSrf",
    "Project",
    "Pull",
    "Intersect",
    "MatchSrf",
    "BlendSrf",
    "EdgeSrf",
    "Sweep2",
    "WireCut",
    "SplitFace",
    "ProjectToCPlane",
    "CurveBoolean",
];

/// Owner request 2026-12-30 ("its hard to tell if a rail was selected"): an earlier
/// step's pick draws highlighted in every display mode while staying out of
/// `scene.selected`, and the highlight clears when the command finishes or on Esc.
fn rail_picked(a: &mut App) -> u32 {
    typed(a, "Sweep1\n");
    pick(a, L0);
    assert_eq!(
        a.runner.step_kind(),
        Some(StepKind::ObjectsMulti),
        "at the cross-section prompt: {}",
        said(a)
    );
    a.sync();
    let rail = 0u32;
    assert_eq!(a.scene.picked, vec![rail], "the rail is highlighted");
    assert!(
        !a.scene.selected.contains(&rail),
        "the rail is not selected"
    );
    assert!(a.scene.drawn_selected().contains(&rail));
    for mode in [
        crate::render::Mode::Wireframe,
        crate::render::Mode::Shaded,
        crate::render::Mode::Rendered,
    ] {
        for wires in [true, false] {
            assert_eq!(
                a.scene.colors(mode, wires)[rail as usize],
                crate::render::SELECTED,
                "{mode:?} wires={wires}: the rail draws in the selection colour"
            );
        }
    }
    assert_ne!(
        a.scene.colors(crate::render::Mode::Wireframe, true)[1],
        crate::render::SELECTED,
        "an unpicked line is not highlighted"
    );
    rail
}

#[test]
fn earlier_picks_draw_highlighted_until_the_command_ends() {
    let mut a = four_lines();
    let n = a.scene.doc.objects.len();
    rail_picked(&mut a);
    click(&mut a, L1);
    typed(&mut a, "\n");
    for _ in 0..4 {
        super::boolean_bg_tests::wait(&mut a);
        if a.runner.active_name().is_none() {
            break;
        }
        a.sync();
        assert!(
            !a.scene.picked.is_empty(),
            "highlight kept at later prompts"
        );
        typed(&mut a, "\n");
    }
    a.sync();
    assert!(
        a.scene.doc.objects.len() > n,
        "Sweep1 finished: {}",
        said(&a)
    );
    assert!(a.scene.picked.is_empty(), "finished: highlight cleared");

    let mut a = four_lines();
    rail_picked(&mut a);
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    a.sync();
    assert!(a.runner.active_name().is_none(), "Esc cancelled");
    assert!(a.scene.picked.is_empty(), "Esc: highlight cleared");
    assert_ne!(
        a.scene.colors(crate::render::Mode::Wireframe, true)[0],
        crate::render::SELECTED
    );
}
