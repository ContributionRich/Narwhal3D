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

fn said(a: &App) -> String {
    a.hud.cmd.transcript().join("\n")
}

const REFUSED: &str = "already selected for an earlier prompt";

/// Four separated lines: L0 the x axis, L1 a short cross line at x=0, L2 parallel to
/// L0 at y=5, L3 a short cross line at x=10. Click points sit on one line only.
const L0: P3 = [5.0, 0.0, 0.0];
const L1: P3 = [0.0, 0.7, 0.0];
const L2: P3 = [5.0, 5.0, 0.0];
const L3: P3 = [10.0, 0.7, 0.0];

fn four_lines() -> App {
    let mut a = app();
    typed(
        &mut a,
        "Line\n0,0,0\n10,0,0\nLine\n0,-1,0\n0,1,0\nLine\n0,5,0\n10,5,0\nLine\n10,-1,0\n10,1,0\n",
    );
    assert_eq!(a.scene.doc.objects.len(), 4, "{}", said(&a));
    a.scene.selected.clear();
    a.sync();
    a
}

/// Every multi-step pick command driven with the same object at two selection steps.
/// (command, clicks of earlier steps, clicks that complete the later step).
const TABLE: &[(&str, &[P3], &[P3])] = &[
    ("Sweep1", &[L0], &[L1]),
    ("Sweep2", &[L0, L2], &[L1]),
];

/// Step 1 takes `first`; at the next selection step clicking the same object is
/// refused, Enter does not take it as preselection, and the step still completes.
fn drive(cmd: &str, first: &[P3], rest: &[P3]) -> Result<(), String> {
    let mut a = four_lines();
    let n = a.scene.doc.objects.len();
    typed(&mut a, &format!("{cmd}\n"));
    for p in first {
        click(&mut a, *p);
        if a.runner.step_kind() == Some(StepKind::ObjectsMulti) {
            typed(&mut a, "\n");
        }
    }
    if !matches!(a.runner.step_kind(), Some(StepKind::Objects | StepKind::ObjectsMulti)) {
        return Err(format!("{cmd}: not at a later selection step: {}", said(&a)));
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
        .filter_map(|(c, f, r)| drive(c, f, r).err())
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
        click(&mut a, L0);
        if a.runner.step_kind() == Some(StepKind::ObjectsMulti) {
            typed(&mut a, "\n");
        }
        let k1 = a.runner.step_kind();
        if [k0, k1].iter().all(|k| matches!(k, Some(StepKind::Objects | StepKind::ObjectsMulti))) {
            click(&mut a, L0);
            eprintln!("DIAG {cmd} | {:?} | {}", a.runner.active_name(), a.hud.cmd.transcript().iter().rev().take(3).cloned().collect::<Vec<_>>().join(" || "));
        }
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    }
}

const DIAG: &[&str] = &[
    "Sweep1", "Sweep2", "Loft", "NetworkSrf", "ExtrudeCrvAlongCrv", "Pipe", "RailRevolve",
    "FlowAlongSrf", "Split", "Trim", "BooleanUnion", "BooleanDifference", "BooleanIntersection",
    "BooleanSplit", "MeshBooleanDifference", "MeshBooleanIntersection", "MeshBooleanSplit",
    "CurveBoolean", "Revolve", "ExtrudeSrfAlongCrv", "Flow", "OrientOnSrf", "Project", "Pull",
    "Intersect", "MatchSrf", "BlendSrf", "EdgeSrf", "Sweep2", "WireCut", "SplitFace",
    "ProjectToCPlane", "CurveBoolean",
];
