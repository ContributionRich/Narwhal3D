// SPDX-License-Identifier: GPL-3.0-or-later
use super::super::tests::{app, typed};
use super::*;
use crate::render::{Gpu, Mode};
use crate::{camera, snap};

const COLORS: [[u8; 4]; 3] = [[220, 30, 30, 255], [30, 200, 30, 255], [30, 30, 220, 255]];

fn doc(a: &App) -> &hd::Document {
    &a.history.authority.as_ref().unwrap().doc
}

fn steps(a: &App) -> usize {
    doc(a).undo_count()
}

/// Paints the newest object with `color`.
fn paint(a: &mut App, color: [u8; 4]) -> [u8; 16] {
    let authority = a.history.authority.as_mut().unwrap();
    let id = *authority.doc.object_ids().last().unwrap();
    let mut t = authority.doc.begin("colour");
    t.set_object_color(id, 1, color).unwrap();
    t.commit();
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    a.scene.rebuild();
    id.0
}

fn select(a: &mut App, ids: &[[u8; 16]]) {
    a.scene.selected.clear();
    a.scene.reselect(ids);
    a.sync();
}

/// Three squares [0,4]^2 shifted by (1,1) each, all overlapping around (3,3), as solid
/// hatches A, B, C (red, green, blue) in that creation order; the squares are removed.
fn hatches() -> (App, [[u8; 16]; 3]) {
    let mut a = app();
    let mut ids = [[0; 16]; 3];
    for k in 0..3 {
        typed(
            &mut a,
            &format!("Rectangle\n{k},{k},0\n{},{},0\n", k + 4, k + 4),
        );
        let square = a.scene.doc.objects.last().unwrap().id;
        select(&mut a, &[square]);
        typed(&mut a, "Hatch\n\n");
        ids[k] = paint(&mut a, COLORS[k]);
        select(&mut a, &[square]);
        typed(&mut a, "Delete\n");
    }
    assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
    (a, ids)
}

/// The order the view draws the objects in, as A = 0, B = 1, C = 2.
fn drawn(a: &App, ids: &[[u8; 16]; 3]) -> Vec<usize> {
    let exact = Default::default();
    let wires = crate::tess::wires(&a.scene.doc, 100.0, &exact);
    let mut out: Vec<usize> = wires
        .owner
        .iter()
        .filter_map(|&o| {
            let id = a.scene.doc.objects[o as usize].id;
            ids.iter().position(|i| *i == id)
        })
        .collect();
    out.dedup();
    out
}

/// Which of the three colours a Top view shows at `p` (nothing selected).
fn seen(a: &App, mode: Mode, p: [f64; 3]) -> Option<usize> {
    let mut scene = crate::Scene::new(a.scene.doc.clone(), 201.0, 201.0);
    scene.active = 0;
    scene.maximize(true);
    scene.views[0].mode = mode;
    scene.views[0].camera.parallel = true;
    scene.views[0].camera.rotation = camera::VIEW_TOP;
    scene.views[0].camera.cplane = camera::CPLANE_TOP;
    scene.views[0]
        .camera
        .zoom_extents([-1.0, -1.0, 0.0], [7.0, 7.0, 0.0]);
    let device = Gpu::new(None, Gpu::instance()).expect("a GPU adapter");
    let (w, _, px, _) = scene.render_readback(&device, 0).unwrap();
    let (x, y) = snap::project(&scene.views[0].camera, p).unwrap();
    // A line is about a pixel wide: the strongest colour within a pixel.
    let mut best: Option<(i32, usize)> = None;
    for (dx, dy) in (-1..=1).flat_map(|y| (-1..=1).map(move |x| (x, y))) {
        let k = ((y as i32 + dy) as usize * w as usize + (x as i32 + dx) as usize) * 4;
        let c = [px[k] as i32, px[k + 1] as i32, px[k + 2] as i32];
        for n in 0..3 {
            let lead = c[n] - c[(n + 1) % 3].max(c[(n + 2) % 3]);
            if lead > 40 && best.is_none_or(|b| lead > b.0) {
                best = Some((lead, n));
            }
        }
    }
    best.map(|b| b.1)
}

/// Where all three hatches overlap.
const ALL: [f64; 3] = [3.0, 3.0, 0.0];

fn run(a: &mut App, ids: &[[u8; 16]], command: &str) {
    select(a, ids);
    typed(a, &format!("{command}\n"));
}

#[test]
fn front_and_back_redraw_solid_hatches_and_survive_save_and_reopen() {
    let (mut a, ids) = hatches();
    assert_eq!(drawn(&a, &ids), [0, 1, 2]);
    let n = steps(&a);
    run(&mut a, &[ids[0]], "BringToFront");
    assert_eq!(steps(&a), n + 1, "{:?}", a.hud.cmd.transcript());
    assert_eq!(drawn(&a, &ids), [1, 2, 0]);
    assert_eq!(seen(&a, Mode::Shaded, ALL), Some(0), "A on top");
    run(&mut a, &[ids[0]], "BringToFront");
    assert_eq!(steps(&a), n + 1, "already in front: no Undo step");
    run(&mut a, &[ids[0]], "SendToBack");
    assert_eq!(steps(&a), n + 2);
    assert_eq!(drawn(&a, &ids), [0, 1, 2]);
    assert_eq!(seen(&a, Mode::Shaded, ALL), Some(2));
    run(&mut a, &[ids[2]], "SendToBack");
    assert_eq!(drawn(&a, &ids), [2, 0, 1]);
    assert_eq!(seen(&a, Mode::Shaded, ALL), Some(1));
    typed(&mut a, "Undo\n");
    assert_eq!(seen(&a, Mode::Shaded, ALL), Some(2), "one Undo step");
    typed(&mut a, "Redo\n");
    assert_eq!(drawn(&a, &ids), [2, 0, 1]);

    let values: Vec<i32> = ids
        .iter()
        .map(|&i| doc(&a).object(hd::Id(i)).unwrap().attributes.draw_order)
        .collect();
    assert!(values[2] < values[0], "{values:?}");
    let dir = std::env::temp_dir().join(format!("narwhal-draw-order-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let authority = a.history.authority.as_mut().unwrap();
    authority.doc.save_3dm(&dir.join("a.3dm")).unwrap();
    authority.doc.save_narwhal(&dir.join("a.narwhal")).unwrap();
    for again in [
        hd::Document::open_3dm(&dir.join("a.3dm")).unwrap(),
        hd::Document::open_narwhal(&dir.join("a.narwhal")).unwrap(),
    ] {
        let read: Vec<i32> = ids
            .iter()
            .map(|&i| again.object(hd::Id(i)).unwrap().attributes.draw_order)
            .collect();
        assert_eq!(read, values);
        let shown = crate::authority::display_cache(&again).unwrap();
        assert_eq!(shown.draw_order_of(&ids[2]), values[2]);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn forward_and_backward_swap_one_pair_and_clear_restores_creation_order() {
    let (mut a, ids) = hatches();
    let n = steps(&a);
    run(&mut a, &[ids[2]], "BringForward");
    run(&mut a, &[ids[0]], "SendBackward");
    assert_eq!(steps(&a), n, "the ends have nowhere to go");
    run(&mut a, &[ids[0]], "BringForward");
    assert_eq!(drawn(&a, &ids), [1, 0, 2]);
    assert_eq!(seen(&a, Mode::Shaded, ALL), Some(2));
    typed(&mut a, "Undo\n");
    assert_eq!(drawn(&a, &ids), [0, 1, 2]);
    run(&mut a, &[ids[2]], "SendBackward");
    assert_eq!(steps(&a), n + 1);
    assert_eq!(drawn(&a, &ids), [0, 2, 1]);
    assert_eq!(seen(&a, Mode::Shaded, ALL), Some(1));
    run(&mut a, &[ids[0]], "BringToFront");
    assert_eq!(drawn(&a, &ids), [2, 1, 0]);
    run(&mut a, &ids, "ClearDrawOrder");
    assert_eq!(steps(&a), n + 3, "{:?}", a.hud.cmd.transcript());
    assert_eq!(drawn(&a, &ids), [0, 1, 2]);
    assert!(a.scene.doc.draw_order.is_empty());
    let said = a.hud.cmd.transcript().join("\n");
    assert!(
        said.contains("2 object(s) changed; 1 without a draw order skipped"),
        "{said}"
    );
    run(&mut a, &[ids[0]], "ClearDrawOrder");
    assert_eq!(steps(&a), n + 3, "nothing to clear: no Undo step");
}

/// Coincident and crossing curves: the one in front shows.
#[test]
fn coincident_curves_show_the_one_in_front() {
    let mut a = app();
    let mut ids = [[0; 16]; 2];
    for (k, line) in ["Line\n0,3,0\n6,3,0\n", "Line\n0,3,0\n6,3,0\n"]
        .iter()
        .enumerate()
    {
        typed(&mut a, line);
        ids[k] = paint(&mut a, COLORS[k]);
    }
    let at = [3.3, 3.0, 0.0];
    for mode in [Mode::Wireframe, Mode::Shaded] {
        assert_eq!(seen(&a, mode, at), Some(1), "creation order in {mode:?}");
    }
    run(&mut a, &[ids[0]], "BringToFront");
    select(&mut a, &[]);
    for mode in [Mode::Wireframe, Mode::Shaded] {
        assert_eq!(seen(&a, mode, at), Some(0), "brought to front in {mode:?}");
    }
}

/// A curve under a solid hatch brought to the front is covered by it.
#[test]
fn a_hatch_in_front_covers_a_curve() {
    let (mut a, ids) = hatches();
    typed(&mut a, "Line\n2.5,3,0\n3.5,3,0\n");
    let line = paint(&mut a, COLORS[1]);
    let at = [3.0, 3.0, 0.0];
    assert_eq!(
        seen(&a, Mode::Shaded, at),
        Some(1),
        "the line over the hatches"
    );
    run(&mut a, &[ids[2]], "BringToFront");
    select(&mut a, &[]);
    assert_eq!(seen(&a, Mode::Shaded, at), Some(2), "covered");
    run(&mut a, &[line], "BringToFront");
    select(&mut a, &[]);
    assert_eq!(seen(&a, Mode::Shaded, at), Some(1));
}

#[test]
fn refusals_and_the_selection_prompt() {
    let (mut a, ids) = hatches();
    let n = steps(&a);
    typed(&mut a, "BringToFront\n");
    assert_eq!(a.prompt(), "Select objects to bring to the front:");
    a.key(crate::app::Key::Esc, 0, "");
    run(&mut a, &[ids[0]], "BringToFront Sideways");
    assert!(a
        .hud
        .cmd
        .transcript()
        .join("\n")
        .contains("takes no options"));
    typed(&mut a, "Box\n8,8,0\n9,9,0\n1\n");
    let solid = a.scene.doc.objects.last().unwrap().id;
    let n = n + 1;
    // A solid alone: nothing to order, nothing changes.
    run(&mut a, &[solid], "BringToFront");
    let said = a.hud.cmd.transcript().join("\n");
    assert!(
        said.contains("BringToFront: select curves, hatches"),
        "{said}"
    );
    assert_eq!(steps(&a), n);
    // MEASURED (help): a mixed selection orders what takes a draw order and ignores
    // the solid.
    run(&mut a, &[ids[0], solid], "BringToFront");
    let said = a.hud.cmd.transcript().join("\n");
    assert!(
        said.contains("1 object(s) changed; 1 object(s) that take no draw order ignored"),
        "{said}"
    );
    assert_eq!(steps(&a), n + 1);
    assert_eq!(a.scene.doc.draw_order.len(), 1);
    assert!(a.scene.doc.draw_order.contains_key(&ids[0]));
    // The selection prompt does not pick the solid.
    let k = a
        .scene
        .doc
        .objects
        .iter()
        .position(|o| o.id == solid)
        .unwrap() as u32;
    assert!(a.draw_order_pick_filtered("BringToFront", k));
    let h = a
        .scene
        .doc
        .objects
        .iter()
        .position(|o| o.id == ids[1])
        .unwrap() as u32;
    assert!(!a.draw_order_pick_filtered("SendToBack", h));
    assert!(!a.draw_order_pick_filtered("Move", k));
    select(&mut a, &[]);
    typed(&mut a, "BringToFront\n");
    let cam = *a.scene.camera();
    let (x, y) = snap::project(&cam, [8.5, 8.0, 1.0]).unwrap();
    assert_eq!(a.pick_object(x, y), Some(k), "the click lands on the solid");
    a.pick_for_click(x, y);
    assert!(a.scene.selected.is_empty(), "the solid is not picked");
    let (x, y) = snap::project(&cam, [0.0, 2.0, 0.0]).unwrap();
    a.pick_for_click(x, y);
    assert_eq!(a.scene.selected.len(), 1, "a hatch is picked");
    a.key(crate::app::Key::Esc, 0, "");
}

#[test]
fn points_take_a_draw_order() {
    let mut a = app();
    typed(&mut a, "Point\n1,1,0\n");
    typed(&mut a, "Point\n2,2,0\n");
    let ids: Vec<[u8; 16]> = a.scene.doc.objects.iter().map(|o| o.id).collect();
    assert_eq!(ids.len(), 2, "{:?}", a.hud.cmd.transcript());
    let n = steps(&a);
    run(&mut a, &[ids[0]], "BringToFront");
    assert_eq!(steps(&a), n + 1, "{:?}", a.hud.cmd.transcript());
    assert!(a.scene.doc.draw_order_of(&ids[0]) > 0);
    let k = a
        .scene
        .doc
        .objects
        .iter()
        .position(|o| o.id == ids[0])
        .unwrap() as u32;
    assert!(!a.draw_order_pick_filtered("BringToFront", k));
}

#[test]
fn values_change_as_little_as_the_order_needs() {
    let zero = |chosen: usize| -> Vec<(i32, bool)> { (0..3).map(|i| (0, i == chosen)).collect() };
    assert_eq!(one_step(&zero(0), true), Some(vec![0, -1, 0]));
    assert_eq!(one_step(&zero(2), false), Some(vec![0, 1, 0]));
    assert_eq!(one_step(&zero(2), true), Some(vec![0, 0, 0]));
    // Two selected neighbours move up together.
    assert_eq!(
        one_step(&[(0, true), (0, true), (0, false)], true),
        Some(vec![0, 0, -1])
    );
    assert_eq!(to_end(&zero(0), true), Some(vec![1, 0, 0]));
    // Already strictly beyond every other: left as it is.
    assert_eq!(to_end(&[(5, true), (0, false)], true), Some(vec![5, 0]));
    assert_eq!(to_end(&[(-5, true), (0, false)], false), Some(vec![-5, 0]));
    assert_eq!(to_end(&zero(2), false), Some(vec![0, 0, -1]));
    // Selected objects keep their order among themselves.
    let mixed = [(5, true), (7, false), (-2, true)];
    assert_eq!(to_end(&mixed, true), Some(vec![9, 7, 8]));
    assert_eq!(to_end(&mixed, false), Some(vec![-1, 7, -2]));
    assert_eq!(to_end(&[(i32::MAX, false), (0, true)], true), None);
}
