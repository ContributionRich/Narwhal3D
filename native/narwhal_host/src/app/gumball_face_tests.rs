// SPDX-License-Identifier: GPL-3.0-or-later
//! Ctrl-drag extrusion of one picked face (#70), driven by real presses, moves and releases
//! of the mouse on the drawn handles.
use super::boolean_bg_tests::{counters, doc, wait};
use super::facecmds::tests::{at_z, face_where, last, summary};
use super::tests::{app, typed};
use super::*;
use crate::exact::Source;
use narwhal_host_document as hd;
use narwhal_host_gumball as hg;
use narwhal_host_select::PartKind;
use serde_json::{json, Value};

const CUBE: &str = r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#;
const SLAB_WITH_HOLE: &str = r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":10,"dy":10,"dz":4},"b":{"kind":"cylinder","radius":2,"height":4,"xform":[1,0,0,5,0,1,0,5,0,0,1,0,0,0,0,1]}}"#;
/// Two blocks of 4 x 10 x 10 on a 2 high base: an open-topped channel along y.
const CHANNEL: &str = r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":10,"dy":10,"dz":10},"b":{"kind":"box","dx":2,"dy":10,"dz":8,"xform":[1,0,0,4,0,1,0,0,0,0,1,2,0,0,0,1]}}"#;

fn add(a: &mut App, source: Source) -> hd::Id {
    a.ensure_authority().unwrap();
    a.history
        .add(&mut a.scene.doc, Geometry::Solid(source))
        .unwrap();
    a.scene.rebuild();
    a.scene.selected.clear();
    a.sync();
    hd::Id(a.scene.doc.objects.last().unwrap().id)
}

fn part(id: hd::Id, kind: PartKind, index: u32) -> (u128, PartKind, u32) {
    (u128::from_le_bytes(id.0), kind, index)
}

fn pick(a: &mut App, id: hd::Id, index: u32) {
    a.scene.selected.clear();
    a.sel_parts = vec![part(id, PartKind::Face, index)];
    a.sync();
}

/// One solid from `recipe`, its face at the height `z` picked, the Gumball shown.
fn with_top(recipe: &str, z: f64) -> (App, hd::Id) {
    let mut a = app();
    let id = add(&mut a, Source::Recipe(recipe.into()));
    if !a.hud.flag("gumball") {
        a.hud.toggle("gumball");
    }
    let top = face_where(&a, id, |s| at_z(s, z));
    pick(&mut a, id, top);
    (a, id)
}

/// Where the handle can be pressed: on the screen and in the world.
fn grip(a: &App, kind: u32, axis: i32) -> ((f64, f64), P3) {
    let w = a.gumball_widget(a.scene.active).expect("a gumball");
    let i = (w.handles.iter())
        .position(|h| h.kind == kind && h.axis == axis)
        .unwrap_or_else(|| panic!("no handle {kind}/{axis}"));
    let cam = a.scene.camera();
    (w.handles[i].hot.iter().flatten())
        .filter_map(|p| Some((snap::project(cam, *p)?, *p)))
        .find(|((x, y), _)| crate::gumball::pick(cam, &w, [*x, *y]) == Some(i))
        .unwrap_or_else(|| panic!("handle {kind}/{axis} is covered"))
}

/// The pointer's way on the screen for `d` world units along `dir` at the Gumball.
fn way(a: &App, dir: P3, d: f64) -> (f64, f64) {
    let w = a.gumball_widget(a.scene.active).unwrap();
    let (o, cam) = (w.frame.origin, a.scene.camera());
    let p = snap::project(cam, o).unwrap();
    let q = snap::project(cam, [0, 1, 2].map(|i| o[i] + dir[i] * w.size)).unwrap();
    ((q.0 - p.0) * d / w.size, (q.1 - p.1) * d / w.size)
}

fn drag(a: &mut App, from: (f64, f64), to: (f64, f64), shift: bool) {
    a.cursor(from.0, from.1);
    a.press_with(from.0, from.1, shift, true);
    for k in 1..=4 {
        let t = f64::from(k) / 4.0;
        a.cursor(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
    }
}

/// Ctrl-drags a handle whose distance is measured along `dir`.
fn pull(a: &mut App, kind: u32, axis: i32, dir: P3, d: f64) {
    let (from, _) = grip(a, kind, axis);
    let (dx, dy) = way(a, dir, d);
    let to = (from.0 + dx, from.1 + dy);
    drag(a, from, to, false);
    a.release(to.0, to.1);
}

/// Ctrl-drags the Move-2D handle across `axis` by the world vector `v` in its plane.
fn slide(a: &mut App, axis: i32, v: P3) {
    let (from, p) = grip(a, hg::KIND_PLANE, axis);
    let to = snap::project(a.scene.camera(), [0, 1, 2].map(|i| p[i] + v[i])).unwrap();
    drag(a, from, to, false);
    a.release(to.0, to.1);
}

fn recipe(a: &App, id: hd::Id) -> Option<String> {
    let o = doc(a).object(id).unwrap();
    o.geometry.recipe().map(str::to_string)
}

fn near(v: &Value, want: f64) -> bool {
    let v = v.as_f64().unwrap();
    (v - want).abs() <= 1e-7 * want.abs().max(1.0)
}

/// One airtight solid of these faces, this volume and this box.
fn check(a: &App, id: hd::Id, faces: Value, volume: f64, bounds: [f64; 6]) {
    let s = summary(a, id);
    assert_eq!(s["airtight"], json!(true), "{}", last(a));
    assert_eq!(s["face_types"], faces);
    assert!(near(&s["volume"], volume), "{} not {volume}", s["volume"]);
    for (k, want) in bounds.iter().enumerate() {
        assert!(
            near(&s["bounds"][k], *want),
            "{} not {bounds:?}",
            s["bounds"]
        );
    }
}

const Z: P3 = [0.0, 0.0, 1.0];

/// The move arrow: out adds the swept volume, in cuts it; the same object, one Undo step,
/// a recipe, and the solid is selected.
#[test]
fn ctrl_drag_on_the_arrow_extrudes_the_face_out_and_in() {
    for (d, said) in [
        (3.0, "Gumball: face extruded by 3, volume 1000 to 1300"),
        (-4.0, "Gumball: face extruded by 4, volume 1000 to 600"),
    ] {
        let (mut a, id) = with_top(CUBE, 10.0);
        typed(&mut a, "Line\n20,0,0\n22,0,0\n");
        let top = face_where(&a, id, |s| at_z(s, 10.0));
        pick(&mut a, id, top);
        let before = a.scene.doc.objects.clone();
        let n = doc(&a).undo_count();
        pull(&mut a, hg::KIND_MOVE, 2, Z, d);
        assert_eq!(last(&a), said);
        let h = 10.0 + d;
        check(
            &a,
            id,
            json!({"PLANE": 6}),
            100.0 * h,
            [0.0, 0.0, 0.0, 10.0, 10.0, h],
        );
        assert_eq!(doc(&a).undo_count(), n + 1, "one Undo step");
        assert!(doc(&a).undo_name().unwrap().starts_with("Gumball Move"));
        let r: Value = serde_json::from_str(&recipe(&a, id).expect("a recipe")).unwrap();
        assert_eq!(
            (&r["kind"], &r["b"]["a"]["kind"]),
            (&json!("boolean"), &json!("native_master"))
        );
        assert_eq!(a.scene.doc.objects.len(), 2, "no other object is made");
        assert!(a.sel_parts.is_empty(), "the faces are numbered anew");
        assert_eq!(a.scene.selected_ids(), [id.0]);
        assert!(a.scene.preview.triangles.is_empty(), "the preview is gone");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects, before);
        typed(&mut a, "Redo\n");
        assert!(near(&summary(&a, id)["volume"], 100.0 * h));
    }
}

/// The extrude dot shows for a face that can be extruded and needs no Ctrl.
#[test]
fn the_extrude_dot_extrudes_the_face() {
    let (mut a, id) = with_top(CUBE, 10.0);
    let (from, _) = grip(&a, hg::KIND_EXTRUDE_HANDLE, 2);
    let (dx, dy) = way(&a, Z, 2.5);
    a.press_with(from.0, from.1, false, false);
    a.cursor(from.0 + dx, from.1 + dy);
    a.release(from.0 + dx, from.1 + dy);
    check(
        &a,
        id,
        json!({"PLANE": 6}),
        1250.0,
        [0.0, 0.0, 0.0, 10.0, 10.0, 12.5],
    );
}

/// Every Scale handle goes along the face's own normal: the sides stay straight.
#[test]
fn ctrl_drag_on_a_scale_handle_goes_along_the_face_normal() {
    for (axis, d) in [(0, 3.0), (2, 3.0), (1, -4.0)] {
        let (mut a, id) = with_top(CUBE, 10.0);
        pull(&mut a, hg::KIND_SCALE, axis, Z, d);
        let h = 10.0 + d;
        check(
            &a,
            id,
            json!({"PLANE": 6}),
            100.0 * h,
            [0.0, 0.0, 0.0, 10.0, 10.0, h],
        );
    }
    // A slanted face: along its normal, not along an axis.
    let mut a = app();
    let id = add(
        &mut a,
        Source::Recipe(
            r#"{"kind":"box","dx":10,"dy":10,"dz":10,"xform":[1,0,0,0,0,0.6,-0.8,0,0,0.8,0.6,0,0,0,0,1]}"#
                .into(),
        ),
    );
    let n = [0.0, -0.8, 0.6];
    let top = (0..6)
        .find(|&k| {
            pick(&mut a, id, k);
            a.gumball_face_normal()
                .is_ok_and(|m| (0..3).all(|i| (m[i] - n[i]).abs() < 1e-9))
        })
        .unwrap();
    pick(&mut a, id, top);
    pull(&mut a, hg::KIND_SCALE, 0, n, 2.0);
    check(
        &a,
        id,
        json!({"PLANE": 6}),
        1200.0,
        [0.0, -9.6, 0.0, 10.0, 6.0, 15.2],
    );
}

/// The Move-2D handle sweeps along the drag itself, so the new part leans.
#[test]
fn ctrl_drag_on_the_move_2d_handle_follows_the_drag() {
    let (mut a, id) = with_top(CUBE, 10.0);
    slide(&mut a, 1, [2.0, 0.0, 3.0]);
    // 10 walls and faces: the lower front and back sides join the leaning ones' planes.
    check(
        &a,
        id,
        json!({"PLANE": 8}),
        1300.0,
        [0.0, 0.0, 0.0, 12.0, 10.0, 13.0],
    );
    let (mut a, id) = with_top(CUBE, 10.0);
    slide(&mut a, 1, [2.0, 0.0, -3.0]);
    let s = summary(&a, id);
    // The slanted prism leaves the solid at x = 10: 3 x 2 / 2 x 10 of it cuts nothing.
    assert!(near(&s["volume"], 1000.0 - 300.0 + 30.0), "{}", s["volume"]);
    assert_eq!(s["airtight"], json!(true));
}

/// The neighbours stay exact: a hole goes on through the new part, a cylinder gets longer.
#[test]
fn curved_neighbours_stay_exact() {
    let hole = std::f64::consts::PI * 4.0;
    for d in [2.0, -1.5] {
        let (mut a, id) = with_top(SLAB_WITH_HOLE, 4.0);
        pull(&mut a, hg::KIND_MOVE, 2, Z, d);
        let h = 4.0 + d;
        check(
            &a,
            id,
            json!({"PLANE": 6, "CYLINDER": 1}),
            (100.0 - hole) * h,
            [0.0, 0.0, 0.0, 10.0, 10.0, h],
        );
    }
    let (mut a, id) = with_top(r#"{"kind":"cylinder","radius":2,"height":5}"#, 5.0);
    pull(&mut a, hg::KIND_SCALE, 0, Z, 3.0);
    check(
        &a,
        id,
        json!({"PLANE": 2, "CYLINDER": 1}),
        hole * 8.0,
        [-2.0, -2.0, 0.0, 2.0, 2.0, 8.0],
    );
}

/// A solid without a recipe is extruded too; its result has none either, as with Booleans.
#[test]
fn a_solid_without_a_recipe_keeps_having_none() {
    let mut a = app();
    let id = add(&mut a, Source::Master(crate::exact::replay(CUBE).unwrap()));
    let top = face_where(&a, id, |s| at_z(s, 10.0));
    pick(&mut a, id, top);
    pull(&mut a, hg::KIND_MOVE, 2, Z, 3.0);
    check(
        &a,
        id,
        json!({"PLANE": 6}),
        1300.0,
        [0.0, 0.0, 0.0, 10.0, 10.0, 13.0],
    );
    assert_eq!(recipe(&a, id), None);
}

/// Drags `go` and expects this refusal and no change at all.
fn refused(a: &mut App, why: &str, go: impl FnOnce(&mut App)) {
    let (before, n) = (a.scene.doc.objects.clone(), doc(a).undo_count());
    let picked = (a.sel_parts.clone(), a.scene.selected.clone());
    go(a);
    assert!(last(a).contains(why), "{} -- not: {why}", last(a));
    assert_eq!(a.scene.doc.objects, before, "{why}");
    assert_eq!(doc(a).undo_count(), n, "{why}");
    assert_eq!((a.sel_parts.clone(), a.scene.selected.clone()), picked);
    assert!(a.gum.is_none() && a.scene.preview.triangles.is_empty());
}

#[test]
fn directions_in_the_face_plane_and_no_distance_are_refused() {
    let (mut a, _) = with_top(CUBE, 10.0);
    let in_plane = "the direction lies in the plane of the picked face. Nothing was changed.";
    let x = [1.0, 0.0, 0.0];
    refused(&mut a, in_plane, |a| {
        let (from, _) = grip(a, hg::KIND_MOVE, 0);
        a.press_with(from.0, from.1, false, true);
        assert!(a.gum.is_none(), "no drag starts");
        a.release(from.0, from.1);
    });
    refused(&mut a, in_plane, |a| pull(a, hg::KIND_MOVE, 0, x, 3.0));
    // The handle's plane leaves the face, this drag in it does not.
    refused(&mut a, in_plane, |a| slide(a, 1, [3.0, 0.0, 0.0]));
    // Less than the document can tell apart is no way out of the plane either.
    refused(&mut a, in_plane, |a| slide(a, 1, [3.0, 0.0, 0.0005]));
    refused(&mut a, "the distance must not be 0", |a| {
        let (from, _) = grip(a, hg::KIND_MOVE, 2);
        let (dx, dy) = way(a, Z, 3.0);
        drag(a, from, (from.0 + dx, from.1 + dy), false);
        a.cursor(from.0, from.1);
        a.release(from.0, from.1);
    });
    // The handle in the face's own plane shows from above; its press already refuses.
    typed(&mut a, "SetView World Top\n");
    a.sync();
    refused(&mut a, in_plane, |a| {
        let (from, _) = grip(a, hg::KIND_PLANE, 2);
        a.press_with(from.0, from.1, false, true);
        assert!(a.gum.is_none(), "no drag starts");
        a.release(from.0, from.1);
    });
}

#[test]
fn picks_that_are_not_one_planar_face_of_a_solid_are_refused() {
    let (mut a, id) = with_top(CUBE, 10.0);
    let up = |a: &mut App| pull(a, hg::KIND_MOVE, 2, Z, 3.0);
    let top = a.sel_parts[0];
    let bottom = face_where(&a, id, |s| at_z(s, 0.0));
    a.sel_parts.push(part(id, PartKind::Face, bottom));
    a.sync();
    assert!(!a.gumball_extrude_available());
    refused(&mut a, "several faces at once is not implemented yet", up);
    a.sel_parts = vec![part(id, PartKind::Edge, 0)];
    a.sync();
    refused(&mut a, "edges and vertices is not implemented yet", up);
    a.sel_parts = vec![top];
    a.scene.selected = vec![0];
    a.sync();
    refused(&mut a, "pick the face alone, without other objects", up);

    // The side of a cylinder.
    let (mut a, id) = with_top(r#"{"kind":"cylinder","radius":2,"height":5}"#, 5.0);
    assert!(a.gumball_extrude_available());
    let side = face_where(&a, id, |s| s["face_types"] == json!({"CYLINDER": 1}));
    pick(&mut a, id, side);
    assert!(!a.gumball_extrude_available(), "no dots");
    refused(&mut a, "a curved face is not implemented yet", up);

    // An open box: its bottom deleted.
    let (mut a, id) = with_top(CUBE, 10.0);
    let bottom = face_where(&a, id, |s| at_z(s, 0.0));
    pick(&mut a, id, bottom);
    typed(&mut a, "DeleteFace\n");
    let top = face_where(&a, id, |s| at_z(s, 10.0));
    pick(&mut a, id, top);
    refused(
        &mut a,
        "the polysurface is open: a closed solid is needed",
        up,
    );
}

#[test]
fn results_that_are_not_one_solid_are_refused() {
    // The whole cube is cut away.
    let (mut a, _) = with_top(CUBE, 10.0);
    refused(&mut a, "the result is not one airtight solid", |a| {
        pull(a, hg::KIND_MOVE, 2, Z, -12.0)
    });
    // The base of a channel cut through leaves two blocks.
    let (mut a, id) = with_top(CHANNEL, 2.0);
    refused(&mut a, "the result is not one airtight solid", |a| {
        pull(a, hg::KIND_MOVE, 2, Z, -3.0)
    });
    // Not through: still one.
    pull(&mut a, hg::KIND_MOVE, 2, Z, -1.0);
    assert!(
        near(&summary(&a, id)["volume"], 840.0 - 20.0),
        "{}",
        last(&a)
    );
}

/// What this does not add keeps its own refusal.
#[test]
fn ctrl_rotate_and_the_dots_other_modes_keep_refusing() {
    let (mut a, _) = with_top(CUBE, 10.0);
    refused(&mut a, "Ctrl-drag Rotate (straight loft", |a| {
        let (from, _) = grip(a, hg::KIND_ROTATE, 2);
        drag(a, from, (from.0 + 30.0, from.1), false);
        a.release(from.0 + 30.0, from.1);
    });
    refused(
        &mut a,
        "an open extrusion of a face is not implemented yet",
        |a| pull(a, hg::KIND_EXTRUDE_HANDLE, 2, Z, 3.0),
    );
    refused(
        &mut a,
        "Both Sides from the dot is not implemented yet",
        |a| {
            let (from, _) = grip(a, hg::KIND_EXTRUDE_HANDLE, 2);
            a.press_with(from.0, from.1, true, false);
            a.release(from.0, from.1);
        },
    );
}

/// From straight above, the normal has no length on the screen.
#[test]
fn a_face_seen_straight_on_is_not_scaled() {
    let (mut a, _) = with_top(CUBE, 10.0);
    typed(&mut a, "SetView World Top\n");
    a.sync();
    refused(&mut a, "the face is seen straight on", |a| {
        let (from, _) = grip(a, hg::KIND_SCALE, 0);
        drag(a, from, (from.0 + 30.0, from.1), false);
        a.release(from.0 + 30.0, from.1);
    });
}

/// While the button is down: the walls and the far face, not the whole solid; Esc drops it.
#[test]
fn the_drag_previews_the_face_only() {
    let (mut a, _) = with_top(CUBE, 10.0);
    let (before, n) = (a.scene.doc.objects.clone(), doc(&a).undo_count());
    let (from, _) = grip(&a, hg::KIND_SCALE, 0);
    let (dx, dy) = way(&a, Z, 3.0);
    drag(&mut a, from, (from.0 + dx, from.1 + dy), false);
    let p = &a.scene.preview.positions;
    assert!(!p.is_empty());
    for (k, lo, hi) in [(0, 0.0, 10.0), (1, 0.0, 10.0), (2, 10.0, 13.0)] {
        let at = |f: fn(f64, f64) -> f64, z: f64| p.iter().map(|q| q[k]).fold(z, f);
        assert!((at(f64::min, 1e9) - lo).abs() < 1e-7, "axis {k}");
        assert!((at(f64::max, -1e9) - hi).abs() < 1e-7, "axis {k}");
    }
    a.key(Key::Esc, 0, "");
    a.release(from.0 + dx, from.1 + dy);
    assert!(a.scene.preview.triangles.is_empty());
    assert_eq!(a.scene.doc.objects, before);
    assert_eq!(doc(&a).undo_count(), n);
}

/// Extruding again and again keeps the recipe small: a step adds the face, not the solid a
/// second time (the fifth would then add 16 times what the first one did).
#[test]
fn further_extrusions_do_not_double_the_recipe() {
    let (mut a, id) = with_top(CUBE, 10.0);
    let mut sizes = vec![recipe(&a, id).unwrap().len()];
    for k in 1..=5 {
        pull(&mut a, hg::KIND_MOVE, 2, Z, 1.0);
        let h = 10.0 + f64::from(k);
        check(
            &a,
            id,
            json!({"PLANE": 6}),
            100.0 * h,
            [0.0, 0.0, 0.0, 10.0, 10.0, h],
        );
        sizes.push(recipe(&a, id).unwrap().len());
        let top = face_where(&a, id, |s| at_z(s, h));
        pick(&mut a, id, top);
    }
    let (first, fifth) = (sizes[1] - sizes[0], sizes[5] - sizes[4]);
    assert!(fifth < 4 * first, "{sizes:?}");
}

/// The object stays itself: name and layer, also after saving and opening, where the
/// recipe builds the same solid again.
#[test]
fn name_layer_and_recipe_survive_saving() {
    let (mut a, id) = with_top(CUBE, 10.0);
    a.scene.selected = vec![0];
    a.sel_parts.clear();
    typed(&mut a, "SetObjectName\nLid\n");
    let top = face_where(&a, id, |s| at_z(s, 10.0));
    pick(&mut a, id, top);
    let was = doc(&a).object(id).unwrap().attributes.clone();
    assert_eq!(was.name, "Lid");
    typed(&mut a, "Layer New Other Current Other\n");
    pull(&mut a, hg::KIND_MOVE, 2, Z, 3.0);
    assert_eq!(doc(&a).object(id).unwrap().attributes, was);
    let file = std::env::temp_dir().join(format!("nw-gumball-face-{}.narwhal", std::process::id()));
    typed(&mut a, &format!("SaveAs {}\n", file.display()));
    let mut b = app();
    typed(&mut b, &format!("Open {}\n", file.display()));
    std::fs::remove_file(&file).unwrap();
    let id = hd::Id(b.scene.doc.objects[0].id);
    assert_eq!(doc(&b).object(id).unwrap().attributes.name, "Lid");
    check(
        &b,
        id,
        json!({"PLANE": 6}),
        1300.0,
        [0.0, 0.0, 0.0, 10.0, 10.0, 13.0],
    );
    let again = crate::exact::replay(&recipe(&b, id).unwrap()).unwrap();
    let again = hd::Master::measure(again.into()).unwrap();
    assert!(near(&again.summary["volume"], 1300.0));
}

/// A live session computes on the worker: no exact kernel work on the UI thread, the same
/// solid as the synchronous path, one Undo step, and Esc drops it.
#[test]
fn a_live_face_extrusion_runs_on_its_worker() {
    let (mut sync, one) = with_top(SLAB_WITH_HOLE, 4.0);
    pull(&mut sync, hg::KIND_MOVE, 2, Z, 2.25);
    let (mut a, id) = with_top(SLAB_WITH_HOLE, 4.0);
    a.background_exact = true;
    let (before, n) = (a.scene.doc.objects.clone(), doc(&a).undo_count());
    pull(&mut a, hg::KIND_MOVE, 2, Z, 2.5);
    assert!(a.exact_job_running(), "{}", last(&a));
    a.key(Key::Esc, 0, "");
    assert!(!a.exact_job_running());
    assert_eq!(last(&a), "Gumball extrude cancelled: nothing changed");
    assert_eq!(a.scene.doc.objects, before);

    let work = counters();
    pull(&mut a, hg::KIND_MOVE, 2, Z, 2.25);
    assert!(a.exact_job_running(), "{}", last(&a));
    wait(&mut a);
    assert_eq!(counters(), work, "exact work on the UI thread");
    assert_eq!(doc(&a).undo_count(), n + 1);
    assert_eq!(last(&a), last(&sync));
    assert_eq!(summary(&a, id), summary(&sync, one));
    assert_eq!(recipe(&a, id), recipe(&sync, one));
    assert_eq!(a.scene.selected_ids(), [id.0]);
    assert!(a.sel_parts.is_empty());

    // A refusal found on the worker.
    let top = face_where(&a, id, |s| at_z(s, 6.25));
    pick(&mut a, id, top);
    let before = a.scene.doc.objects.clone();
    pull(&mut a, hg::KIND_MOVE, 2, Z, -9.0);
    wait(&mut a);
    assert!(last(&a).ends_with("Nothing was changed."), "{}", last(&a));
    assert_eq!(a.scene.doc.objects, before);
}
