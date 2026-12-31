//! SPDX-License-Identifier: GPL-3.0-or-later
//! SelVolumeObject (#1739).
use super::super::boolean_bg_tests::{counters, doc, wait};
use super::super::facecmds::tests::{last, with_fixture};
use super::super::tests::{app, typed};
use super::*;
use crate::exact::Source;
use crate::tess::P3;
use std::sync::Arc;

fn put(a: &mut App, g: Geometry) -> hd::Id {
    a.ensure_authority().unwrap();
    a.history.add(&mut a.scene.doc, g).unwrap();
    a.scene.rebuild();
    a.sync();
    hd::Id(a.scene.doc.objects.last().unwrap().id)
}

fn solid(a: &mut App, body: &str, at: P3) -> hd::Id {
    let [x, y, z] = at;
    let xform = format!("[1,0,0,{x},0,1,0,{y},0,0,1,{z},0,0,0,1]");
    let recipe = format!("{{{body},\"xform\":{xform}}}");
    put(a, Geometry::Solid(Source::Recipe(recipe)))
}

fn ball(a: &mut App, r: f64, at: P3) -> hd::Id {
    solid(a, &format!("\"kind\":\"sphere\",\"radius\":{r}"), at)
}

fn stored(a: &mut App, archive: Arc<[u8]>) -> hd::Id {
    a.ensure_authority().unwrap();
    let authority = a.history.authority.as_mut().unwrap();
    let layer = authority.layer().unwrap();
    let object = authority.doc.new_object(archive, layer).unwrap();
    let id = authority.step("Add", |t| t.add_object(object)).unwrap();
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    a.scene.rebuild();
    a.sync();
    id
}

fn line(p: P3, q: P3) -> Geometry {
    Geometry::Curve(crate::edit::line_curve(p, q))
}

/// The box from 0,0,0 to 10,10,10, and nothing selected.
fn room() -> (App, hd::Id) {
    let mut a = app();
    let id = solid(&mut a, r#""kind":"box","dx":10,"dy":10,"dz":10"#, [0.0; 3]);
    a.scene.selected.clear();
    (a, id)
}

fn choose(a: &mut App, ids: &[hd::Id]) {
    let at = |id: &hd::Id| a.scene.doc.objects.iter().position(|o| o.id == id.0);
    a.scene.selected = ids.iter().map(|id| at(id).unwrap() as u32).collect();
    a.sync();
}

/// What the command selects for `volume`, from nothing.
fn inside(a: &mut App, volume: hd::Id) -> Vec<hd::Id> {
    a.scene.selected.clear();
    typed(a, "SelVolumeObject\n");
    a.sel_volume_object_pick(volume);
    assert!(a.exc.is_none(), "{}", last(a));
    a.selected_ids()
}

/// Issue #1739's acceptance: a box around one of two spheres, typed and clicked.
#[test]
fn a_box_around_one_of_two_spheres_selects_that_one() {
    let (mut a, room) = room();
    let near = ball(&mut a, 2.0, [5.0; 3]);
    ball(&mut a, 2.0, [30.0, 5.0, 5.0]);
    a.scene.selected.clear();
    let before: Vec<_> = doc(&a).objects().cloned().collect();
    let undos = doc(&a).undo_count();
    typed(&mut a, "SelVolumeObject\n");
    let ask = "Select a closed surface or polysurface to select inside:";
    assert_eq!(a.prompt(), ask);
    let (x, y) = crate::snap::project(a.scene.camera(), [0.0, 0.0, 10.0]).unwrap();
    a.click(x, y);
    assert_eq!(last(&a), "1 object added to selection.");
    assert_eq!(a.selected_ids(), [near]);
    assert!(a.exc.is_none());
    assert_eq!(doc(&a).undo_count(), undos, "a selection is no edit");
    assert_eq!(doc(&a).objects().cloned().collect::<Vec<_>>(), before);
    // From inside, the other way round, there is nothing.
    assert!(inside(&mut a, near).is_empty());
    assert_eq!(last(&a), "0 objects added to selection.");
    assert_eq!(inside(&mut a, room), [near]);
}

#[test]
fn what_is_no_closed_solid_is_refused_and_asked_again() {
    let (mut a, open) = with_fixture(1, false);
    let mesh = put(
        &mut a,
        Geometry::Mesh {
            vertices: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            triangles: vec![[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]],
        },
    );
    let curve = put(&mut a, line([0.0; 3], [1.0; 3]));
    let point = put(&mut a, Geometry::Point([0.0; 3]));
    choose(&mut a, &[curve, point]);
    let undos = doc(&a).undo_count();
    typed(&mut a, "SelVolumeObject\n");
    for (id, why) in [
        (open, "is not closed -- pick another"),
        (mesh, "is a mesh (meshes are not implemented yet) -- pick"),
        (curve, "is not a surface or polysurface -- pick another"),
        (point, "is not a surface or polysurface -- pick another"),
    ] {
        a.sel_volume_object_pick(id);
        assert!(last(&a).contains(why), "{why}: {}", last(&a));
        assert!(a.exc.is_some(), "{why}");
    }
    typed(&mut a, "Box1\n");
    assert!(last(&a).contains("Box1 -- typed objects are not implemented yet"));
    typed(&mut a, "\n");
    assert_eq!(last(&a), "SelVolumeObject cancelled");
    typed(&mut a, "SelVolumeObject\n");
    a.key(crate::app::Key::Esc, 0, "");
    assert!(a.exc.is_none());
    assert_eq!(a.selected_ids(), [curve, point]);
    assert_eq!(doc(&a).undo_count(), undos);
}

/// A polysurface as a file holds it, without an exact master: closed or not, the exact
/// form decides.
#[test]
fn a_plain_polysurface_from_a_file_is_a_volume_too() {
    let mut a = app();
    let at = |z| [[0.0, 0.0, z], [9.0, 0.0, z], [9.0, 9.0, z], [0.0, 9.0, z]];
    let corners = [at(0.0), at(9.0)].concat().try_into().unwrap();
    let boxed = stored(&mut a, hd::build::brep_box(corners).unwrap());
    let sheet = hd::build::nurbs_surface(
        false,
        [2, 2],
        [2, 2],
        &[2., 2., 2., 2., 4., 2., 4., 2., 2., 4., 4., 2.],
        &[0., 1.],
        &[0., 1.],
    );
    let sheet = stored(&mut a, sheet.unwrap());
    let point = put(&mut a, Geometry::Point([5.0; 3]));
    assert_eq!(inside(&mut a, boxed), [sheet, point]);
    typed(&mut a, "SelNone\nSelVolumeObject\n");
    a.sel_volume_object_pick(sheet);
    assert!(last(&a).contains("not one closed solid"), "{}", last(&a));
    assert!(a.selected_ids().is_empty());
}

/// Each kind of object, once inside and once not.
#[test]
fn every_kind_of_object_is_decided_on_its_exact_geometry() {
    // 3 x 1 x 1 with a slot from above, x 1 to 2, down to z 0.5.
    let (mut a, slotted) = with_fixture(13, false);
    let mut want = vec![put(&mut a, line([0.2, 0.5, 0.2], [2.8, 0.5, 0.2]))];
    // Its ends are in, its middle is in the slot.
    put(&mut a, line([0.2, 0.5, 0.7], [2.8, 0.5, 0.7]));
    let mesh = |z: f64| Geometry::Mesh {
        // The last vertex belongs to no face: it is not there.
        vertices: vec![[0.2, 0.2, z], [2.8, 0.2, z], [2.8, 0.8, z], [9.0; 3]],
        triangles: vec![[0, 1, 2]],
    };
    want.push(put(&mut a, mesh(0.2)));
    put(&mut a, mesh(0.7));
    want.push(put(&mut a, Geometry::Point([0.5; 3])));
    put(&mut a, Geometry::Point([1.5, 0.5, 0.7]));
    // On the boundary.
    want.push(put(&mut a, Geometry::Point([3.0, 0.5, 0.5])));
    want.push(ball(&mut a, 0.2, [0.5; 3]));
    ball(&mut a, 0.2, [1.5, 0.5, 0.45]);
    assert_eq!(inside(&mut a, slotted), want);
    assert_eq!(last(&a), "5 objects added to selection.");
}

/// A text is where it is drawn.
#[test]
fn an_annotation_is_inside_with_all_that_is_drawn() {
    let (mut a, room) = room();
    typed(&mut a, "Dim\n1,1,0\n4,1,0\n2,3,0\n");
    let small = hd::Id(a.scene.doc.objects.last().unwrap().id);
    typed(&mut a, "Dim\n1,1,0\n14,1,0\n2,3,0\n");
    assert_eq!(a.scene.doc.objects.len(), 3, "{}", last(&a));
    assert_eq!(inside(&mut a, room), [small]);
}

/// The members of a block, carried by its placement, count as one object.
#[test]
fn a_block_is_inside_when_all_its_members_are() {
    let (mut a, room) = room();
    let members = [
        solid(&mut a, r#""kind":"box","dx":1,"dy":2,"dz":1"#, [0.0; 3]),
        put(&mut a, Geometry::Point([0.0, 6.0, 0.0])),
        put(&mut a, line([0.0; 3], [0.0, 3.0, 0.0])),
    ];
    // A quarter turn about Z and a move: y becomes -x.
    let turned = |x: f64| {
        [
            0.0, -1.0, 0.0, x, 1.0, 0.0, 0.0, 5.0, 0.0, 0.0, 1.0, 5.0, 0.0, 0.0, 0.0, 1.0,
        ]
    };
    let authority = a.history.authority.as_mut().unwrap();
    let layer = authority.layer().unwrap();
    // The point is at x - 6, the solid from x - 2 to x.
    let placed = authority.step("Block", |t| {
        let (def, _) = t.create_block("B", [0.0; 3], &members)?;
        let mut place = |x| {
            let o = t.document().new_instance(def, &turned(x), layer)?;
            t.add_object(o)
        };
        Ok([place(8.0)?, place(5.0)?, place(10.5)?, place(-20.0)?])
    });
    let placed = placed.unwrap();
    a.refresh_display().unwrap();
    let got = inside(&mut a, room);
    assert!(got.contains(&placed[0]), "{got:?}");
    for out in &placed[1..] {
        assert!(!got.contains(out), "{got:?}");
    }
    // A block is no volume.
    typed(&mut a, "SelVolumeObject\n");
    choose(&mut a, &[]);
    a.sel_volume_object_pick(placed[0]);
    assert!(last(&a).contains("is not a surface"), "{}", last(&a));
}

#[test]
fn groups_come_whole_and_locked_objects_and_the_volume_stay_out() {
    let (mut a, room) = room();
    let near = put(&mut a, Geometry::Point([5.0; 3]));
    let far = put(&mut a, Geometry::Point([50.0; 3]));
    let other = put(&mut a, Geometry::Point([6.0; 3]));
    let kept = put(&mut a, Geometry::Point([60.0; 3]));
    choose(&mut a, &[room, near, far]);
    typed(&mut a, "Group\n");
    a.scene.doc.locked.insert(other.0);
    assert_eq!(inside(&mut a, room), [near, far]);
    assert_eq!(last(&a), "2 objects added to selection.");
    // Two selected objects are kept, and the closed one among them is asked for.
    choose(&mut a, &[room, kept, near]);
    typed(&mut a, "SelVolumeObject\n");
    assert!(a.exc.is_some());
    a.sel_volume_object_pick(room);
    assert_eq!(a.selected_ids(), [near, far, kept]);
    assert_eq!(last(&a), "1 object added to selection.");
}

/// One selected closed object is the volume at once; in a live session the exact work is
/// the worker's.
#[test]
fn a_preselected_volume_runs_at_once_on_the_worker() {
    let run = |background: bool| {
        let (mut a, room) = room();
        let near = ball(&mut a, 1.25, [5.0; 3]);
        a.background_exact = background;
        choose(&mut a, &[room]);
        let before = counters();
        typed(&mut a, "SelVolumeObject\n");
        if background {
            assert!(a.exact_job_running(), "{}", last(&a));
            assert_eq!(counters(), before, "no OCCT work on the UI thread");
            wait(&mut a);
        }
        assert_eq!(a.selected_ids(), [near]);
        assert!(a.exc.is_none());
        last(&a)
    };
    assert_eq!(run(true), run(false));
}

/// Esc while the worker runs: the selection stays as it was.
#[test]
fn escape_during_the_work_selects_nothing() {
    let (mut a, room) = room();
    ball(&mut a, 1.5, [5.0; 3]);
    a.background_exact = true;
    choose(&mut a, &[room]);
    typed(&mut a, "SelVolumeObject\n");
    assert!(a.exact_job_running());
    a.key(crate::app::Key::Esc, 0, "");
    wait(&mut a);
    assert!(a.exc.is_none());
    assert_eq!(a.selected_ids(), [room]);
}

/// What has no exact form, or no answer, is never guessed: it is left out by name.
#[test]
fn what_cannot_be_decided_is_left_out_and_named() {
    let (mut a, room) = room();
    let ring = r#"{"kind":"sphere","radius":1}"#;
    typed(&mut a, "Circle\n5,5,0\n2\n");
    let circle = hd::Id(a.scene.doc.objects.last().unwrap().id);
    choose(&mut a, &[circle]);
    typed(&mut a, "Hatch\n\n");
    assert_eq!(a.scene.doc.objects.len(), 3, "{}", last(&a));
    assert_eq!(inside(&mut a, room), [circle]);
    let told = "1 object added to selection. 1 object left out: Hatch is not implemented yet.";
    assert_eq!(last(&a), told);

    let volume = doc(&a).exact_shape_input(room).unwrap();
    let id = |k: u8| hd::Id([k; 16]);
    let bad = || Piece::Plain(Part::Shape(b"no shape".to_vec().into()));
    let at = |p: P3| Piece::Plain(Part::Points(vec![p]));
    let ball = || Piece::Recipe(ring.into());
    let mut asked: Asked = vec![
        (id(1), "a".into(), Ok(vec![bad(), at([5.0; 3])])),
        (id(2), "b".into(), Ok(vec![at([5.0; 3]), bad()])),
        // One piece outside is an answer.
        (id(3), "c".into(), Ok(vec![bad(), at([50.0; 3])])),
        (id(4), "d".into(), Ok(vec![at([50.0; 3]), at([5.0; 3])])),
        (id(5), "e".into(), Ok(vec![at([5.0; 3])])),
        (id(6), "f".into(), Ok(vec![Piece::Recipe("{}".into())])),
        // Half in the box where it is, and in it where its block carries it.
        (id(7), "g".into(), Ok(vec![ball()])),
    ];
    let mut m = [0.0; 16];
    (m[0], m[5], m[10], m[15]) = (2.0, 2.0, 2.0, 1.0);
    (m[3], m[7], m[11]) = (5.0, 5.0, 5.0);
    asked.push((
        id(8),
        "h".into(),
        Ok(vec![Piece::Placed(Box::new(ball()), m)]),
    ));
    asked.push((id(9), "i".into(), Ok(vec![bad()])));
    let found = find((room, "x".into(), volume), asked, 1e-3).unwrap();
    assert_eq!(found.inside, [id(5), id(8)]);
    let told = " 4 objects left out, not decidable exactly: f, a, b and 1 more.";
    assert_eq!(found.left_out, told);
}

#[test]
fn the_command_is_wired() {
    let name = "SelVolumeObject";
    assert!(crate::app::HOST_RUN_COMMANDS.contains(&name));
    assert!(crate::app::HOST_DISPATCH_KEYS.contains(&"selvolumeobject"));
    assert!(crate::help_lines::help_line(name).is_some());
    let (mut a, _) = room();
    a.run_chrome_command("selvolumeobject");
    assert!(a.prompt().starts_with("Select a closed surface"));
}
