// SPDX-License-Identifier: GPL-3.0-or-later
//! A live session's exact Boolean runs on a worker: the UI thread composes, replays,
//! measures and tessellates nothing for it, keeps its input for after it, Esc discards
//! it, and the commit is ONE Undo step holding exactly the synchronous path's result.
use super::tests::{app, typed};
use super::*;
use crate::exact::{self, Source};
use narwhal_host_document as hd;

/// UI-thread counters of every exact OCCT stage a Boolean has.
pub(super) fn counters() -> [u64; 4] {
    [
        exact::booleans_on_this_thread(),
        exact::measures_on_this_thread(),
        exact::tessellations_on_this_thread(),
        hd::measures_on_this_thread(),
    ]
}

/// A recipe box and, overlapping it, a recipe sphere plus (with `master`) an OCCT
/// master with no recipe (the sphere's exact shape, moved), all selected. `r`: the
/// sphere radius, distinct per test (the exact caches are process-wide).
fn operands(background: bool, master: bool, select: bool, r: f64) -> App {
    let mut a = app();
    a.background_exact = background;
    typed(&mut a, "Box\n0,0,0\n4,4,0\n4\n");
    typed(&mut a, &format!("Sphere\n4,4,4\n{r}\n"));
    if master {
        let Some(Geometry::Solid(Source::Recipe(json))) =
            a.scene.doc.objects.last().map(|o| o.geometry.clone())
        else {
            panic!("{:?}", a.hud.cmd.transcript())
        };
        let moved = exact::translate(
            &Source::Master(exact::replay(&json).unwrap()),
            [-3.0, 0.5, -1.0],
        )
        .unwrap();
        a.history
            .add(&mut a.scene.doc, Geometry::Solid(moved))
            .unwrap();
        a.scene.rebuild();
    }
    if select {
        typed(&mut a, "SelAll\n");
    }
    a
}

pub(super) fn wait(a: &mut App) {
    let t = std::time::Instant::now();
    while a.exact_job_running() {
        assert!(
            t.elapsed().as_secs() < 120,
            "the Boolean worker never finished"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        a.exact_jobs_poll();
    }
}

pub(super) fn doc(a: &App) -> &hd::Document {
    &a.history.authority.as_ref().unwrap().doc
}

/// Each object's exact master, recipe and summary, in document order.
type Exact = Vec<(
    Vec<u8>,
    Option<String>,
    serde_json::Map<String, serde_json::Value>,
)>;
fn exact_state(a: &App) -> Exact {
    let d = doc(a);
    d.object_ids()
        .iter()
        .map(|&id| {
            let o = d.object(id).unwrap();
            let m = o.master.as_ref().expect("an exact master");
            (
                m.bintools.to_vec(),
                o.geometry.recipe().map(str::to_string),
                (*m.summary).clone(),
            )
        })
        .collect()
}

/// The command line for `op` on the operands (Union: the selection; Difference: the
/// first object minus the others).
fn line(a: &App, op: &str) -> String {
    if op == "BooleanUnion" {
        return "BooleanUnion\n".into();
    }
    let names: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
    format!("{op}\n{}\n\n{}\n\n", names[0], names[1..].join("\n"))
}

fn same_as_synchronous(op: &str, master: bool, r: f64) {
    let select = op == "BooleanUnion";
    // The worker runs FIRST: nothing the synchronous path caches can help it.
    let mut a = operands(true, master, select, r);
    let operands_n = a.scene.doc.objects.len();
    let undos = doc(&a).undo_count();
    let before = counters();
    let l = line(&a, op);
    typed(&mut a, &l);
    assert!(a.exact_job_running(), "{:?}", a.hud.cmd.transcript());
    assert_eq!(
        a.runner.active_name(),
        Some(op),
        "the command stays running"
    );
    assert_eq!(a.scene.doc.objects.len(), operands_n, "nothing changed yet");
    assert_eq!(doc(&a).undo_count(), undos);
    wait(&mut a);
    assert_eq!(
        counters(),
        before,
        "[booleans, exact measures, tessellations, document measures] on the UI thread"
    );
    let mut sync = operands(false, master, select, r);
    let l = line(&sync, op);
    typed(&mut sync, &l);
    assert!(!sync.exact_job_running());
    assert_eq!(a.runner.active_name(), None, "{:?}", a.hud.cmd.transcript());
    assert_eq!(doc(&a).undo_count(), undos + 1, "ONE Undo step");
    assert_eq!(
        exact_state(&a),
        exact_state(&sync),
        "the synchronous exact result"
    );
    assert_eq!(
        a.hud.cmd.transcript().last(),
        sync.hud.cmd.transcript().last()
    );
    // The same selection after it: Union selects its result (DIFFERENCE is unchanged).
    let ids = |x: &App| x.scene.selected_ids();
    assert_eq!(ids(&a).len(), ids(&sync).len(), "selection after");
    if op == "BooleanUnion" {
        assert_eq!(ids(&a), vec![a.scene.doc.objects.last().unwrap().id]);
    }
    // Its display came from the worker, identical to the synchronous one.
    for (o, s) in a.scene.doc.objects.iter().zip(&sync.scene.doc.objects) {
        assert_eq!(
            a.scene.exact.get(&o.id),
            sync.scene.exact.get(&s.id),
            "display"
        );
        assert_eq!(
            a.scene.exact.edges(&o.id),
            sync.scene.exact.edges(&s.id),
            "snap edges"
        );
    }
    // Undo brings the operands back.
    typed(&mut a, "Undo\n");
    assert_eq!(a.scene.doc.objects.len(), operands_n);
}

#[test]
fn a_live_union_of_recipes_runs_on_its_worker() {
    same_as_synchronous("BooleanUnion", false, 2.25);
}

#[test]
fn a_live_difference_with_a_master_runs_on_its_worker() {
    same_as_synchronous("BooleanDifference", true, 2.5);
}

#[test]
fn esc_cancels_a_running_boolean_and_discards_its_result() {
    let mut a = operands(true, false, true, 2.75);
    let undos = doc(&a).undo_count();
    let ids = doc(&a).object_ids().to_vec();
    typed(&mut a, "BooleanUnion\n");
    assert!(a.exact_job_running());
    a.key(Key::Esc, 0, "");
    assert!(!a.exact_job_running());
    assert_eq!(a.runner.active_name(), None);
    std::thread::sleep(std::time::Duration::from_millis(300));
    a.exact_jobs_poll();
    assert_eq!(doc(&a).object_ids(), ids.as_slice(), "nothing changed");
    assert_eq!(doc(&a).undo_count(), undos);
    assert!(
        a.hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l == "BooleanUnion cancelled: nothing changed"),
        "{:?}",
        a.hud.cmd.transcript()
    );
}

#[test]
fn input_meanwhile_waits_for_the_result() {
    let mut a = operands(true, false, true, 3.0);
    typed(&mut a, "BooleanUnion\n");
    assert!(a.exact_job_running());
    let cam = *a.scene.camera();
    a.click(cam.x0 + 5.0, cam.y0 + 5.0);
    assert_eq!(a.scene.selected.len(), 2, "no pick meanwhile");
    // Undo typed meanwhile is held: run after the commit, it undoes the Boolean.
    typed(&mut a, "Undo\n");
    assert!(a.exact_job_running());
    wait(&mut a);
    assert_eq!(
        a.scene.doc.objects.len(),
        2,
        "the held Undo ran after the commit"
    );
    assert!(
        a.hud.cmd.transcript().iter().any(|l| l == "> Undo"),
        "{:?}",
        a.hud.cmd.transcript()
    );
}
