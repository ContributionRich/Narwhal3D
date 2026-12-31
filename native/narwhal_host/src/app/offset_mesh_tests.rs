// SPDX-License-Identifier: GPL-3.0-or-later
//! OffsetMesh, typed and clicked as a user does.
use crate::app::tests::{app, typed};
use crate::app::App;
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_pure_core::mesh_boolean::{closed_problem, volume};
use narwhal_pure_core::mesh_edit::Face;

type P3 = [f64; 3];
type Mesh = (Vec<P3>, Vec<Face>);

const CUBE: [P3; 8] = [
    [0., 0., 0.],
    [1., 0., 0.],
    [1., 1., 0.],
    [0., 1., 0.],
    [0., 0., 1.],
    [1., 0., 1.],
    [1., 1., 1.],
    [0., 1., 1.],
];
const CUBE_FACES: [Face; 6] = [
    [0, 3, 2, 1],
    [4, 5, 6, 7],
    [0, 1, 5, 4],
    [1, 2, 6, 5],
    [2, 3, 7, 6],
    [3, 0, 4, 7],
];
/// Two squares side by side: 2 by 1, six naked edges.
const PLATE: [P3; 6] = [
    [0., 0., 0.],
    [1., 0., 0.],
    [2., 0., 0.],
    [0., 1., 0.],
    [1., 1., 0.],
    [2., 1., 0.],
];
const PLATE_FACES: [Face; 2] = [[0, 1, 4, 3], [1, 2, 5, 4]];

fn stored_archive(a: &mut App, archive: std::sync::Arc<[u8]>, v: &[P3], f: &[Face]) -> hd::Id {
    a.ensure_authority().unwrap();
    a.history.authority.as_mut().unwrap().pending_archive = Some(archive);
    let g = Geometry::Mesh {
        vertices: v.to_vec(),
        triangles: crate::app::meshcmds::drawn(f),
    };
    a.history.add(&mut a.scene.doc, g).unwrap();
    a.scene.rebuild();
    hd::Id(a.scene.doc.objects.last().unwrap().id)
}

fn add(a: &mut App, v: &[P3], f: &[Face]) -> hd::Id {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let archive = hd::build::mesh(v, f).unwrap();
    stored_archive(a, archive, v, f)
}

fn ids(a: &App) -> Vec<hd::Id> {
    a.scene.doc.objects.iter().map(|o| hd::Id(o.id)).collect()
}

fn stored(a: &App, id: hd::Id) -> Mesh {
    let doc = &a.history.authority.as_ref().unwrap().doc;
    doc.mesh_faces(id).unwrap()
}

fn undos(a: &App) -> usize {
    a.history.authority.as_ref().unwrap().doc.undo_count()
}

fn said(a: &App, what: &str) -> bool {
    a.hud.cmd.transcript().iter().any(|l| l.contains(what))
}

/// The app with one mesh, selected, and what `answers` after `OffsetMesh` made of it.
fn run(v: &[P3], f: &[Face], answers: &str) -> (App, hd::Id, Vec<Mesh>) {
    let mut a = app();
    let id = add(&mut a, v, f);
    let steps = undos(&a);
    a.scene.selected = vec![0];
    typed(&mut a, &format!("OffsetMesh\n{answers}\n"));
    assert_eq!(undos(&a), steps + 1, "{:?}", a.hud.cmd.transcript());
    let new = ids(&a).into_iter().filter(|k| *k != id);
    let made = new.map(|k| stored(&a, k)).collect();
    (a, id, made)
}

fn apart(a: P3, b: P3) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// Acceptance: the unit cube offset 1. By hand each corner goes 1 along its diagonal, so
/// each coordinate 1 / sqrt(3) away from the middle. The offset is selected, the original
/// stays, and one Undo removes the offset.
#[test]
fn a_unit_cube_offset_by_one_moves_every_vertex_one() {
    let (mut a, id, made) = run(&CUBE, &CUBE_FACES, "Distance=1\n");
    assert!(said(&a, "by 1"), "{:?}", a.hud.cmd.transcript());
    let [(v, f)] = &made[..] else {
        panic!("{made:?}")
    };
    assert_eq!(f[..], CUBE_FACES);
    let k = 1.0 / 3f64.sqrt();
    for (p, q) in CUBE.iter().zip(v) {
        let want = p.map(|x| if x > 0.5 { 1.0 + k } else { -k });
        assert!(apart(*q, want) < 1e-15, "{q:?} {want:?}");
        assert!((apart(*q, *p) - 1.0).abs() < 1e-15);
    }
    // What is drawn is what is stored.
    let Geometry::Mesh { vertices, .. } = &a.scene.doc.objects[1].geometry else {
        panic!("not a mesh")
    };
    assert_eq!(vertices, v);
    assert_eq!(a.scene.selected, [1]);
    assert_eq!(stored(&a, id), (CUBE.to_vec(), CUBE_FACES.to_vec()));
    typed(&mut a, "Undo\n");
    assert_eq!(ids(&a), [id]);
}

/// A mesh stored with single-precision vertices is offset in double precision too.
#[test]
fn a_single_precision_mesh_is_offset_in_double_precision() {
    let mut a = app();
    let plain = hd::build::mesh(&CUBE, &CUBE_FACES).unwrap();
    let single = hd::testing::mesh_single(&plain).unwrap();
    stored_archive(&mut a, single, &CUBE, &CUBE_FACES);
    a.scene.selected = vec![0];
    typed(&mut a, "OffsetMesh\n1\n\n");
    let made = stored(&a, ids(&a)[1]).0;
    for (p, q) in CUBE.iter().zip(&made) {
        assert!((apart(*q, *p) - 1.0).abs() < 1e-15);
    }
}

/// By hand: a 2 by 1 plate 0.5 thick has volume 1, a face on each side for each of its two
/// and a wall for each of its six naked edges. Below as above, and 1 thick with BothSides.
#[test]
fn solid_joins_the_two_with_a_wall_at_every_naked_edge() {
    for (answers, low, high) in [
        ("Solid=Yes\n0.5\n", 0.0, 0.5),
        ("Solid=Yes\n-0.5\n", -0.5, 0.0),
        ("Solid=Yes\nBothSides=Yes\n0.5\n", -0.5, 0.5),
        ("Solid=Yes\nBothSides=Yes\n-0.5\n", -0.5, 0.5),
    ] {
        let (a, id, made) = run(&PLATE, &PLATE_FACES, answers);
        assert!(said(&a, "as one closed mesh"));
        let [(v, f)] = &made[..] else {
            panic!("{answers}: {made:?}")
        };
        assert_eq!((v.len(), f.len()), (12, 10), "{answers}");
        assert_eq!(closed_problem(v, f), None, "{answers}");
        assert!(
            (volume(v, f) - 2.0 * (high - low)).abs() < 1e-15,
            "{answers}"
        );
        let z = |p: &P3| p[2];
        assert_eq!(v.iter().map(z).fold(f64::MAX, f64::min), low);
        assert_eq!(v.iter().map(z).fold(f64::MIN, f64::max), high);
        assert_eq!(stored(&a, id).0, PLATE);
    }
}

/// By hand: a cube with the side 1 + 2 / sqrt(3) less the unit cube.
#[test]
fn solid_makes_a_closed_mesh_hollow() {
    let (_, _, made) = run(&CUBE, &CUBE_FACES, "Solid=Yes\n1\n");
    let (v, f) = &made[0];
    assert_eq!((made.len(), v.len(), f.len()), (1, 16, 12));
    assert_eq!(closed_problem(v, f), None);
    let side = 1.0 + 2.0 / 3f64.sqrt();
    assert!((volume(v, f) - (side.powi(3) - 1.0)).abs() < 1e-13);
}

#[test]
fn both_sides_makes_two_meshes_and_delete_input_removes_the_original() {
    let (mut a, id, made) = run(
        &PLATE,
        &PLATE_FACES,
        "BothSides=Yes\nDeleteInput=Yes\n0.25\n",
    );
    assert!(said(&a, "by 0.25 to both sides"));
    assert!(!ids(&a).contains(&id));
    let up = |z: f64| {
        (
            PLATE.map(|p| [p[0], p[1], z]).to_vec(),
            PLATE_FACES.to_vec(),
        )
    };
    assert_eq!(made, [up(0.25), up(-0.25)]);
    // One Undo brings the original back and takes both away.
    typed(&mut a, "Undo\n");
    assert_eq!(ids(&a), [id]);
    // The values are kept for the next run.
    a.scene.selected = vec![0];
    typed(&mut a, "OffsetMesh\n");
    let r = a.crv_tool.as_ref().unwrap();
    assert_eq!(
        r.kind.options(r),
        [
            "Distance=0.25",
            "Solid=No",
            "BothSides=Yes",
            "DeleteInput=Yes"
        ]
    );
}

/// The offset keeps the layer, the name and the vertex colours of the original.
#[test]
fn the_offset_keeps_the_attributes_and_colours() {
    let mut a = app();
    let plain = hd::build::mesh(&PLATE, &PLATE_FACES).unwrap();
    let painted = hd::testing::mesh_painted(&plain).unwrap();
    let id = stored_archive(&mut a, painted.clone(), &PLATE, &PLATE_FACES);
    let authority = a.history.authority.as_mut().unwrap();
    let mut named = authority.doc.object(id).unwrap().clone();
    named.attributes.name = "Plate".into();
    authority.step("Name", |t| t.replace_object(named)).unwrap();
    a.scene.selected = vec![0];
    typed(&mut a, "OffsetMesh\n\n");
    assert!(said(&a, "offset 'Plate' by 1"));
    let doc = &a.history.authority.as_ref().unwrap().doc;
    let new = ids(&a)[1];
    assert_eq!(
        doc.object(new).unwrap().attributes,
        doc.object(id).unwrap().attributes
    );
    let archive = doc.geometry_archive(new).unwrap();
    assert_eq!(
        hd::testing::mesh_paint(&archive).unwrap(),
        hd::testing::mesh_paint(&painted).unwrap()
    );
}

/// Acceptance: zero is refused; so is what is no number. The command goes on, and Esc
/// leaves nothing.
#[test]
fn zero_and_bad_answers_are_refused_and_esc_changes_nothing() {
    let mut a = app();
    let id = add(&mut a, &CUBE, &CUBE_FACES);
    let steps = undos(&a);
    a.scene.selected = vec![0];
    typed(&mut a, "OffsetMesh\n");
    for (answer, says) in [
        ("0", "OffsetMesh: Distance cannot be 0"),
        ("Distance=-0", "OffsetMesh: Distance cannot be 0"),
        ("Distance=far", "OffsetMesh: Distance needs a number"),
        ("Solid=maybe", "OffsetMesh: Solid must be Yes or No"),
        ("banana", "Unknown answer \"banana\""),
    ] {
        let before = a.hud.cmd.transcript().len();
        typed(&mut a, &format!("{answer}\n"));
        let new = &a.hud.cmd.transcript()[before..];
        assert!(new.iter().any(|l| l.contains(says)), "{answer}: {new:?}");
        assert!(a.crv_tool.is_some());
    }
    a.curve_tool_escape();
    assert!(a.crv_tool.is_none());
    assert_eq!((ids(&a), undos(&a)), (vec![id], steps));
}

/// The mesh can be clicked after the command; anything else and two at once are refused.
#[test]
fn one_mesh_is_picked_and_nothing_else() {
    let mut a = app();
    let id = add(&mut a, &PLATE, &PLATE_FACES);
    add(&mut a, &CUBE.map(|p| [p[0] + 5.0, p[1], p[2]]), &CUBE_FACES);
    let line = Geometry::Curve(crate::geom::polyline(&[[0., 5., 0.], [1., 5., 0.]]));
    a.history.add(&mut a.scene.doc, line).unwrap();
    a.scene.rebuild();
    let steps = undos(&a);
    a.scene.selected = vec![0, 1];
    typed(&mut a, "OffsetMesh\n");
    assert!(said(&a, "OffsetMesh: select one mesh"));
    assert_eq!(a.prompt(), "Select mesh to offset:");
    let line = a.scene.doc.objects[2].id_string();
    typed(&mut a, &format!("{line}\n"));
    assert!(said(&a, "is not a mesh"), "{:?}", a.hud.cmd.transcript());
    let (x, y) = crate::snap::project(a.scene.camera(), [0.5, 0.5, 0.0]).unwrap();
    a.click(x, y);
    typed(&mut a, "3\n\n");
    assert_eq!((ids(&a).len(), undos(&a)), (4, steps + 1));
    let made = stored(&a, ids(&a)[3]).0;
    assert_eq!(made, PLATE.map(|p| [p[0], p[1], 3.0]));
    assert_eq!(stored(&a, id).0, PLATE);
}

/// What has no offset is named with the reason, and nothing is recorded.
#[test]
fn meshes_without_an_offset_are_named_and_left_alone() {
    let mut fin = PLATE.to_vec();
    fin.push([1., 0., 1.]);
    let three = [PLATE_FACES[0], PLATE_FACES[1], [1, 4, 6, 6]];
    let turned = [PLATE_FACES[0], [4, 5, 2, 1]];
    let twice = [PLATE_FACES[0], [0, 3, 4, 1]];
    // Two squares that share one corner, and a plate so high that 1e-9 is lost.
    let mut touching = PLATE.to_vec();
    touching.extend([[1., 2., 0.], [2., 2., 0.]]);
    let corner = [PLATE_FACES[0], [4, 5, 7, 6]];
    let far = PLATE.map(|p| [p[0], p[1], 1e9]).to_vec();
    for (v, f, answers, says) in [
        (&fin, &three[..], "Solid=Yes\n\n", "more than two faces"),
        (&fin, &turned[..], "\n", "point to different sides"),
        (&fin, &twice[..], "\n", "has no normal at the vertex 0,0,0"),
        (
            &touching,
            &corner[..],
            "Solid=Yes\n\n",
            "touches itself at the vertex 1,1,0",
        ),
        (
            &far,
            &PLATE_FACES[..],
            "0.000000001\n\n",
            "cannot move by this distance",
        ),
    ] {
        let mut a = app();
        let id = add(&mut a, v, f);
        let (before, steps) = (stored(&a, id), undos(&a));
        a.scene.selected = vec![0];
        typed(&mut a, &format!("OffsetMesh\n{answers}"));
        assert!(said(&a, says), "{says}: {:?}", a.hud.cmd.transcript());
        assert_eq!((ids(&a), undos(&a)), (vec![id], steps));
        assert_eq!(stored(&a, id), before);
    }
    // An n-gon: its outline goes with the offset, but Solid is not implemented for it.
    let mut a = app();
    let plain = hd::build::mesh(&PLATE, &PLATE_FACES).unwrap();
    let ngon = hd::testing::mesh_with_normals(&plain, &[0, 1, 2, 5, 4, 3], &[0, 1]).unwrap();
    let id = stored_archive(&mut a, ngon, &PLATE, &PLATE_FACES);
    let steps = undos(&a);
    a.scene.selected = vec![0];
    typed(&mut a, "OffsetMesh\nSolid=Yes\n\n");
    assert!(said(
        &a,
        "has n-gons: Solid=Yes on it is not implemented yet; nothing changed"
    ));
    assert_eq!((ids(&a), undos(&a)), (vec![id], steps));
    a.scene.selected = vec![0];
    typed(&mut a, "OffsetMesh\nSolid=No\n\n");
    let doc = &a.history.authority.as_ref().unwrap().doc;
    assert_eq!(doc.mesh_ngon_count(ids(&a)[1]).unwrap(), 1);
}

/// Acceptance: the command line runs it, it has a help line, and an enabled menu row runs
/// it (the Mesh menu already had the row, off until the host ran the command).
#[test]
fn the_command_line_help_and_a_menu_reach_it() {
    let mut a = app();
    a.enable_chrome().unwrap();
    let missing = crate::app::menu_reach_tests::missing_from_menus(&a, &[]);
    let reached = (
        crate::app::HOST_RUN_COMMANDS.contains(&"OffsetMesh"),
        crate::app::HOST_DISPATCH_KEYS.contains(&"offsetmesh"),
        crate::help_lines::HELP
            .iter()
            .any(|(k, _)| *k == "OffsetMesh"),
        !missing.contains(&"offsetmesh".to_string()),
    );
    assert_eq!(reached, (true, true, true, true));
}
