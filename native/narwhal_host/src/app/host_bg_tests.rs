// SPDX-License-Identifier: GPL-3.0-or-later
//! A live session's host-run exact commands -- MakeHole and Contour -- run their OCCT
//! work on a worker: the UI thread measures, Booleans and tessellates nothing for them,
//! the command stays running until the commit, Esc discards the result, and the commit
//! is ONE Undo step holding exactly the synchronous path's result.
use super::boolean_bg_tests::{counters, doc, wait};
use super::tests::{app, solid, typed};
use super::*;

/// Each object's exact master, recipe and summary (none for a curve), geometry and
/// colour, in document order.
type Exact = Vec<(
    Option<Vec<u8>>,
    Option<String>,
    Option<serde_json::Map<String, serde_json::Value>>,
    Geometry,
    [u8; 4],
)>;
fn exact_state(a: &App) -> Exact {
    let d = doc(a);
    d.object_ids()
        .iter()
        .map(|&id| {
            let o = d.object(id).unwrap();
            let m = o.master.as_ref();
            (
                m.map(|m| m.bintools.to_vec()),
                o.geometry.recipe().map(str::to_string),
                m.map(|m| (*m.summary).clone()),
                a.scene
                    .doc
                    .objects
                    .iter()
                    .find(|x| x.id == id.0)
                    .unwrap()
                    .geometry
                    .clone(),
                a.scene
                    .doc
                    .objects
                    .iter()
                    .find(|x| x.id == id.0)
                    .unwrap()
                    .color,
            )
        })
        .collect()
}

/// Makes the inputs (`k` keeps each test's sizes distinct: the exact caches are
/// process-wide) and starts the command up to its last input; `go` types that.
type Setup = fn(&mut App, f64);

fn make_hole(a: &mut App, k: f64) {
    hole_at(a, k, 10.0);
}

/// A box and a circle at height `z` (the box top is 10), started up to the depth.
fn hole_at(a: &mut App, k: f64, z: f64) {
    let b = solid(
        a,
        &format!(r#"{{"kind":"box","dx":{},"dy":10,"dz":10}}"#, 10.0 + k),
    );
    typed(a, &format!("Circle\n5,5,{z}\n{}\n", 1.0 + k / 10.0));
    a.scene.selected = vec![a.scene.doc.objects.len() as u32 - 1];
    typed(a, "MakeHole\n");
    let p = a.pick_object_named_for_test(&b);
    a.scene.selected.clear();
    a.shapec_pick_for_test(p);
}

fn contour(a: &mut App, k: f64) {
    solid(
        a,
        &format!(r#"{{"kind":"box","dx":{},"dy":3,"dz":10}}"#, 4.0 + k),
    );
    typed(a, &format!("Circle\n2,1,0\n{}\n", 1.5 + k / 10.0));
    a.scene.selected = vec![0, 1];
    typed(a, "Contour\n0,0,0\n1,0,0\n");
}

fn section(a: &mut App, k: f64) {
    solid(
        a,
        &format!(r#"{{"kind":"box","dx":{},"dy":3,"dz":10}}"#, 4.0 + k),
    );
    typed(a, &format!("Circle\n2,1,0\n{}\n", 1.5 + k / 10.0));
    a.scene.selected = vec![0, 1];
    typed(a, "Section\n0,1,0\n4,1,0\n2,-1,0\n2,5,0\n");
}

fn ready(background: bool, setup: Setup, k: f64) -> App {
    let mut a = app();
    a.ensure_authority().unwrap();
    a.background_exact = background;
    setup(&mut a, k);
    a
}

fn tail(x: &App) -> Vec<String> {
    x.hud
        .cmd
        .transcript()
        .iter()
        .filter(|l| !l.contains("computing"))
        .cloned()
        .collect()
}

/// The worker FIRST, then the synchronous path on identical inputs: the same exact
/// document, transcript, display and selection, ONE Undo step, no OCCT on the UI thread.
fn same_as_synchronous(setup: Setup, last: &str, k: f64, said: &str) {
    let mut a = ready(true, setup, k);
    let objects = a.scene.doc.objects.clone();
    let undos = doc(&a).undo_count();
    let before = counters();
    typed(&mut a, last);
    assert!(a.exact_job_running(), "{:?}", a.hud.cmd.transcript());
    assert_eq!(a.scene.doc.objects, objects, "nothing changed yet");
    wait(&mut a);
    assert_eq!(
        counters(),
        before,
        "[booleans, exact measures, tessellations, document measures] on the UI thread"
    );
    let mut sync = ready(false, setup, k);
    typed(&mut sync, last);
    assert!(!sync.exact_job_running());
    assert_eq!(doc(&a).undo_count(), undos + 1, "{:?}", tail(&a));
    assert_eq!(doc(&sync).undo_count(), undos + 1, "{:?}", tail(&sync));
    assert_eq!(
        exact_state(&a),
        exact_state(&sync),
        "the synchronous result"
    );
    assert_eq!(tail(&a), tail(&sync), "the transcript");
    assert!(tail(&a).iter().any(|l| l.contains(said)), "{:?}", tail(&a));
    assert_eq!(a.scene.selected, sync.scene.selected, "the selection");
    for (o, s) in a.scene.doc.objects.iter().zip(&sync.scene.doc.objects) {
        assert_eq!(
            a.scene.exact.get(&o.id),
            sync.scene.exact.get(&s.id),
            "display"
        );
    }
    typed(&mut a, "Undo\n");
    assert_eq!(a.scene.doc.objects, objects, "ONE Undo brings it back");
}

#[test]
fn a_live_make_hole_runs_on_its_worker() {
    same_as_synchronous(make_hole, "\n", 0.125, "MakeHole: 1 hole cut");
}

#[test]
fn a_live_contour_runs_on_its_worker() {
    same_as_synchronous(contour, "1\n", 0.375, "Contour: created");
}

#[test]
fn a_live_section_runs_on_its_worker() {
    same_as_synchronous(
        section,
        "\n",
        0.25,
        "Section: created 2 curve(s) and 4 point(s)",
    );
}

#[test]
fn esc_cancels_a_running_section() {
    esc_cancels(section, "\n", 0.5, "Section cancelled: nothing changed");
}

/// Esc while it computes: nothing changes, the command ends and says so, and the late
/// result is discarded.
fn esc_cancels(setup: Setup, last: &str, k: f64, said: &str) {
    let mut a = ready(true, setup, k);
    let objects = a.scene.doc.objects.clone();
    let undos = doc(&a).undo_count();
    typed(&mut a, last);
    assert!(a.exact_job_running());
    a.key(Key::Esc, 0, "");
    assert!(!a.exact_job_running());
    std::thread::sleep(std::time::Duration::from_millis(300));
    a.exact_jobs_poll();
    assert_eq!(a.scene.doc.objects, objects, "nothing changed");
    assert_eq!(doc(&a).undo_count(), undos);
    assert!(
        a.hud.cmd.transcript().iter().any(|l| l.ends_with(said)),
        "{:?}",
        a.hud.cmd.transcript()
    );
    // The command ended: a new one starts at once.
    typed(&mut a, "Point\n0,0,40\n");
    assert_eq!(a.scene.doc.objects.len(), objects.len() + 1);
}

#[test]
fn esc_cancels_a_running_make_hole() {
    esc_cancels(
        make_hole,
        "\n",
        0.625,
        "MakeHole cancelled: nothing changed",
    );
}

#[test]
fn esc_cancels_a_running_contour() {
    esc_cancels(contour, "1\n", 0.875, "Contour cancelled: nothing changed");
}

/// A refusal found on the worker ends the command by name, nothing changed.
#[test]
fn a_live_make_hole_that_misses_refuses_by_name() {
    let mut a = ready(true, |a, k| hole_at(a, k, 30.0), 1.125);
    // 1 deep from 20 above the box top misses it: refused on the worker.
    let objects = a.scene.doc.objects.clone();
    typed(&mut a, "1\n");
    wait(&mut a);
    assert_eq!(a.scene.doc.objects, objects);
    assert!(
        a.hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l == "MakeHole: the hole misses the solid; nothing was cut"),
        "{:?}",
        a.hud.cmd.transcript()
    );
}

/// A box (`10 + k` wide) with one recorded through hole at (5, 5), selected, MoveHole /
/// CopyHole started up to the target point.
fn holed(a: &mut App, k: f64, cmd: &str) {
    solid(
        a,
        &format!(
            r#"{{"kind":"boolean","op":"DIFFERENCE","a":{{"kind":"box","dx":{},"dy":10,"dz":10}},"b":{{"kind":"cylinder","radius":1,"height":14,"xform":[1,0,0,5,0,1,0,5,0,0,1,-2,0,0,0,1]}}}}"#,
            10.0 + k
        ),
    );
    a.scene.selected = vec![a.scene.doc.objects.len() as u32 - 1];
    if cmd.ends_with("Hole") {
        typed(a, &format!("{cmd}\n5,5,10\n5,5,10\n"));
    }
}

/// RotateHole up to the angle: the hole, Enter, the centre (5, 3).
fn rotate_hole(a: &mut App, k: f64) {
    holed(a, k, "");
    typed(a, "RotateHole\n5,5,10\n\n5,3,10\n");
}

/// MirrorHole up to the axis end: the hole, Enter, the axis start (6, 0).
fn mirror_hole(a: &mut App, k: f64) {
    holed(a, k, "");
    typed(a, "MirrorHole\n5,5,10\n\n6,0,10\n");
}

#[test]
fn a_live_rotate_hole_runs_on_its_worker() {
    same_as_synchronous(rotate_hole, "90\n", 1.4375, "RotateHole: 1 hole rotated");
}

#[test]
fn a_live_mirror_hole_runs_on_its_worker() {
    same_as_synchronous(
        mirror_hole,
        "6,10,10\n",
        1.5625,
        "MirrorHole: 1 hole mirrored",
    );
}

#[test]
fn esc_cancels_a_running_mirror_hole() {
    esc_cancels(
        mirror_hole,
        "6,10,10\n",
        1.6875,
        "MirrorHole cancelled: nothing changed",
    );
}

fn move_hole(a: &mut App, k: f64) {
    holed(a, k, "MoveHole");
}

fn copy_hole(a: &mut App, k: f64) {
    holed(a, k, "CopyHole");
    typed(a, "2,2,10\n");
}

#[test]
fn a_live_move_hole_runs_on_its_worker() {
    same_as_synchronous(move_hole, "7,6,10\n", 1.375, "MoveHole: 1 hole moved");
}

#[test]
fn a_live_copy_hole_runs_on_its_worker() {
    same_as_synchronous(copy_hole, "\n", 1.625, "CopyHole: 1 copy made");
}

#[test]
fn esc_cancels_a_running_move_hole() {
    esc_cancels(
        move_hole,
        "7,6,10\n",
        1.875,
        "MoveHole cancelled: nothing changed",
    );
}

/// A floor `10 + k` deep and a wall at x = 0 (planar surfaces), FilletSrf / ChamferSrf
/// started up to the second surface's pick.
fn corner(a: &mut App, k: f64, cmd: &str) {
    let s = 10.0 + k;
    solid(
        a,
        &format!(
            r#"{{"kind":"planar_face","loops":[[{{"ctype":"polyline","points":[[0,0,0],[{s},0,0],[{s},10,0],[0,10,0],[0,0,0]]}}]]}}"#
        ),
    );
    solid(
        a,
        r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[0,10,0],[0,10,10],[0,0,10],[0,0,0]]}]]}"#,
    );
    typed(a, &format!("{cmd}\n5,5,0\n"));
}

fn fillet_srf(a: &mut App, k: f64) {
    corner(a, k, "FilletSrf");
}

fn chamfer_srf(a: &mut App, k: f64) {
    corner(a, k, "ChamferSrf");
}

#[test]
fn a_live_fillet_srf_runs_on_its_worker() {
    same_as_synchronous(
        fillet_srf,
        "0,5,5\n",
        2.125,
        "FilletSrf: 1 fillet surface created, both surfaces trimmed",
    );
}

#[test]
fn a_live_chamfer_srf_runs_on_its_worker() {
    same_as_synchronous(
        chamfer_srf,
        "0,5,5\n",
        2.375,
        "ChamferSrf: 1 chamfer surface created, both surfaces trimmed",
    );
}

#[test]
fn esc_cancels_a_running_fillet_srf() {
    esc_cancels(
        fillet_srf,
        "0,5,5\n",
        2.625,
        "FilletSrf cancelled: nothing changed",
    );
}

fn network_srf(a: &mut App, k: f64) {
    super::netsrf::app_tests::grid(a, k);
}

#[test]
fn a_live_network_srf_runs_on_its_worker() {
    same_as_synchronous(
        network_srf,
        "\n",
        2.875,
        "NetworkSrf: 1 surface created from",
    );
}

#[test]
fn esc_cancels_a_running_network_srf() {
    esc_cancels(
        network_srf,
        "\n",
        3.125,
        "NetworkSrf cancelled: nothing changed",
    );
}
