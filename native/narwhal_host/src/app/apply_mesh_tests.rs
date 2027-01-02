// SPDX-License-Identifier: GPL-3.0-or-later
//! ApplyMesh (#1947).
use super::super::tests::{app, typed};
use super::*;
use std::sync::Arc;

type P2 = [f64; 2];
type P3 = [f64; 3];

fn said(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap_or_default()
}
fn heard(a: &App, line: &str) -> bool {
    a.hud.cmd.transcript().iter().any(|l| l == line)
}
fn doc(a: &App) -> &hd::Document {
    &a.history.authority.as_ref().unwrap().doc
}
/// Undo steps, and what the objects are stored as.
fn held(a: &App) -> (usize, Vec<hd::Object>) {
    (doc(a).undo_count(), doc(a).objects().cloned().collect())
}

/// Stores `bytes` as an object named `name`; its id as the app shows it.
fn stored(a: &mut App, bytes: Arc<[u8]>, name: &str) -> String {
    let auth = a.history.authority.as_mut().unwrap();
    let layer = auth.doc.layers()[0].id;
    let mut object = auth.doc.new_object(bytes, layer).unwrap();
    object.attributes.name = name.into();
    let id = object.id;
    auth.step("Test", |t| t.add_object(object)).unwrap();
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    a.scene.rebuild();
    a.sync();
    let mut all = a.scene.doc.objects.iter();
    all.find(|o| o.id == id.0).unwrap().id_string()
}

/// The side of a whole cylinder of radius 2 about the world Z axis: u from 10 to 14 runs
/// around it, v from -1 to 2 from z = 0 to z = 3.
fn cylinder(a: &mut App) -> String {
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let round = [
        [2., 0.],
        [2., 2.],
        [0., 2.],
        [-2., 2.],
        [-2., 0.],
        [-2., -2.],
        [0., -2.],
        [2., -2.],
        [2., 0.],
    ];
    let mut cv = Vec::new();
    for (i, [x, y]) in round.into_iter().enumerate() {
        let w = if i % 2 == 1 { w } else { 1.0 };
        for z in [0., 3.] {
            cv.extend([x * w, y * w, z * w, w]);
        }
    }
    let ku = [10., 10., 11., 11., 12., 12., 13., 13., 14., 14.];
    let bytes = hd::build::nurbs_surface(true, [3, 2], [9, 2], &cv, &ku, &[-1., 2.]).unwrap();
    stored(a, bytes, "Side")
}

/// A flat grid of 2 x 2 quads, with texture coordinates from 0 to 1.
fn grid() -> (Vec<P3>, Vec<[u32; 4]>, Vec<P2>) {
    let at = |i: usize| [(i % 3) as f64 / 2.0, (i / 3) as f64 / 2.0];
    let uv: Vec<P2> = (0..9).map(at).collect();
    let v = uv.iter().map(|[x, y]| [x * 7.0 - 20.0, y * 5.0, 4.0]);
    let f = [0, 1, 3, 4].map(|i| [i, i + 1, i + 4, i + 3]);
    (v.collect(), f.to_vec(), uv)
}
fn textured(v: &[P3], f: &[[u32; 4]], uv: &[P2]) -> Arc<[u8]> {
    hd::testing::mesh_set_texture(&hd::build::mesh(v, f).unwrap(), uv).unwrap()
}

/// Runs the command on `meshes` and `surface` at its prompts.
fn apply(a: &mut App, meshes: &[&str], surface: &str) {
    let at = |n: &&str| {
        let mut all = a.scene.doc.objects.iter();
        all.position(|o| o.id_string() == **n).unwrap() as u32
    };
    a.scene.selected = meshes.iter().map(at).collect();
    typed(a, &format!("ApplyMesh\n{surface}\n"));
    assert!(a.shapec.is_none(), "{}", a.prompt());
}

/// The last object as the document stores it: its id, vertices and faces.
fn last(a: &App) -> (hd::Id, Vec<P3>, Vec<[u32; 4]>) {
    let id = doc(a).objects().last().unwrap().id;
    let (v, f) = doc(a).mesh_faces(id).unwrap();
    (id, v, f)
}
fn near(p: P3, q: P3) -> bool {
    (0..3).all(|k| (p[k] - q[k]).abs() < 1e-9)
}

/// Acceptance: a flat grid with texture coordinates from 0 to 1 on the side of a cylinder.
/// Every vertex is where the surface is at its own coordinate, the seam is met from both
/// ends, the inputs stay, and one Undo step takes the new mesh away again.
#[test]
fn a_flat_grid_wraps_around_a_cylinder_in_one_undo_step() {
    let mut a = app();
    let side = cylinder(&mut a);
    let (v, f, uv) = grid();
    let mesh = stored(&mut a, textured(&v, &f, &uv), "Grid");
    let before = held(&a);
    apply(&mut a, &[&mesh], &side);
    assert_eq!(said(&a), format!("ApplyMesh: applied 1 mesh to {side}"));
    assert_eq!(doc(&a).undo_count(), before.0 + 1);
    assert_eq!(held(&a).1[..2], before.1[..], "the inputs stay");
    assert_eq!(held(&a).1.len(), 3);
    let (id, got, faces) = last(&a);
    assert_eq!(faces, f);
    for (p, [s, t]) in got.iter().zip(&uv) {
        assert!((p[0].hypot(p[1]) - 2.0).abs() < 1e-9, "{p:?} off the side");
        // A half of the turn is a half turn, by the symmetry of the circle's pieces.
        let x = if *s == 0.5 { -2.0 } else { 2.0 };
        assert!(near(*p, [x, 0.0, 3.0 * t]), "{p:?} at {s},{t}");
    }
    // The app draws what the document stores.
    let shown = a.scene.doc.objects.last().unwrap();
    assert_eq!(shown.id, id.0);
    match &shown.geometry {
        Geometry::Mesh { vertices, .. } => assert_eq!(*vertices, got),
        g => panic!("not a mesh: {g:?}"),
    }
    typed(&mut a, "Undo\n");
    assert_eq!(held(&a), before);
}

/// The two directions are not mixed up, and coordinates that no 32-bit number holds exactly
/// still give vertices on the surface.
#[test]
fn each_vertex_is_the_surface_at_its_own_coordinate() {
    let mut a = app();
    let side = cylinder(&mut a);
    let uv = [[0.1, 0.2], [0.35, 0.3], [0.6, 0.9]];
    let v = [[0., 9., 0.], [1., 9., 0.], [0., 10., 0.]];
    let mesh = stored(&mut a, textured(&v, &[[0, 1, 2, 2]], &uv), "Tri");
    apply(&mut a, &[&mesh], &side);
    let (_, got, _) = last(&a);
    for (p, [s, t]) in got.iter().zip(uv) {
        let (s, t) = (f64::from(s as f32), f64::from(t as f32));
        assert!((p[0].hypot(p[1]) - 2.0).abs() < 1e-9, "{p:?}");
        assert!((p[2] - 3.0 * t).abs() < 1e-9, "{p:?}");
        // Inside a quarter turn, by the formula of its piece: w = 1/sqrt 2 in the middle.
        let (q, x) = ((4.0 * s).floor(), (4.0 * s).fract());
        let b = [
            (1. - x) * (1. - x),
            2. * x * (1. - x) * std::f64::consts::FRAC_1_SQRT_2,
            x * x,
        ];
        let w = b[0] + b[1] + b[2];
        let (c, d) = (2.0 * (b[0] + b[1]) / w, 2.0 * (b[1] + b[2]) / w);
        let want = [[c, d], [-d, c], [-c, -d], [d, -c]][q as usize];
        assert!(near(*p, [want[0], want[1], p[2]]), "{p:?} not {want:?}");
    }
}

/// A side of the surface that is one point, as at the tip of a cone: faces there lose a corner
/// or all their area, and the mesh is made all the same.
#[test]
fn a_surface_with_a_tip_is_met_there() {
    let mut a = app();
    let cv = [[0., 0., 0.], [0., 0., 5.], [4., 0., 0.], [0., 0., 5.]];
    let knots = [0., 1.];
    let bytes =
        hd::build::nurbs_surface(false, [2, 2], [2, 2], &cv.concat(), &knots, &knots).unwrap();
    let tip = stored(&mut a, bytes, "Tip");
    let (v, _, uv) = grid();
    // The last one is a triangle with two corners at the tip.
    let f = [[0, 1, 4, 3], [3, 4, 7, 6], [5, 8, 7, 7]];
    let mesh = stored(&mut a, textured(&v, &f, &uv), "Grid");
    apply(&mut a, &[&mesh], &tip);
    let (_, got, faces) = last(&a);
    assert_eq!(faces, f);
    for (p, [s, t]) in got.iter().zip(&uv) {
        let want = [4.0 * s * (1.0 - t), 0.0, 5.0 * t];
        assert!(near(*p, want), "{p:?} at {s},{t}");
    }
}

/// Faces, the n-gon, texture coordinates and colours are kept; the normals are new.
#[test]
fn the_new_mesh_keeps_the_data_of_the_old_one() {
    let mut a = app();
    let side = cylinder(&mut a);
    // A quarter of the turn, so that the normals are clear.
    let uv = [[0., 0.], [0.25, 0.], [0.25, 1.], [0., 1.]];
    let v = uv.map(|[x, y]| [x, y, 9.0]);
    let f = [[0, 1, 2, 2], [0, 2, 3, 3]];
    let plain = hd::build::mesh(&v, &f).unwrap();
    let bytes = hd::testing::mesh_with_normals(&plain, &[0, 1, 2, 3], &[0, 1]).unwrap();
    let rgb = [[9, 8, 7], [1, 2, 3], [40, 80, 120], [255, 0, 1]];
    let bytes = hd::build::mesh_with_vertex_colors(&bytes, &rgb).unwrap();
    let bytes = hd::testing::mesh_set_texture(&bytes, &uv).unwrap();
    let mesh = stored(&mut a, bytes, "Square");
    apply(&mut a, &[&mesh], &side);
    let (id, got, faces) = last(&a);
    assert!(near(got[1], [0., 2., 0.]) && near(got[3], [2., 0., 3.]));
    assert_eq!(faces, f);
    assert_eq!(doc(&a).mesh_texture_coordinates(id).unwrap(), uv);
    let out = doc(&a).geometry_archive(id).unwrap();
    assert_eq!(hd::build::mesh_vertex_colors(&out).unwrap(), rgb);
    let normals = hd::testing::mesh_normals(&out).unwrap();
    assert_eq!(normals.ngons, [[0, 1, 2, 3]]);
    let flat = std::f64::consts::FRAC_1_SQRT_2;
    for n in normals.vertices {
        assert!(
            (n[0] - flat).abs() < 1e-6 && (n[1] - flat).abs() < 1e-6,
            "{n:?}"
        );
    }
}

/// Acceptance: a mesh without texture coordinates is refused by name, also beside one that
/// has them; so is one with too few. Nothing is made.
#[test]
fn a_mesh_without_texture_coordinates_is_refused() {
    let mut a = app();
    let side = cylinder(&mut a);
    let (v, f, uv) = grid();
    let good = stored(&mut a, textured(&v, &f, &uv), "Good");
    let plain = stored(&mut a, hd::build::mesh(&v, &f).unwrap(), "Plain");
    let few = stored(&mut a, textured(&v, &f, &uv[..8]), "Few");
    let before = held(&a);
    for bad in [&plain, &few] {
        apply(&mut a, &[&good, bad], &side);
        assert_eq!(
            said(&a),
            format!("ApplyMesh: {bad} has no texture coordinates")
        );
        assert_eq!(held(&a), before);
    }
}

/// A coordinate outside 0 to 1 is refused on every side, one outside by rounding is not.
#[test]
fn coordinates_outside_0_to_1_are_refused() {
    let mut a = app();
    let side = cylinder(&mut a);
    let v = [[0., 9., 0.], [1., 9., 0.], [0., 10., 0.]];
    for out in [[-0.01, 0.5], [1.01, 0.5], [0.5, -0.01], [0.5, 1.01]] {
        let uv = [[0., 0.], [0.5, 0.25], out];
        let mesh = stored(&mut a, textured(&v, &[[0, 1, 2, 2]], &uv), "Out");
        let before = held(&a);
        apply(&mut a, &[&mesh], &side);
        let says = format!(
            "ApplyMesh: {mesh} has the texture coordinate {},{}, outside 0 to 1: not implemented yet",
            out[0], out[1]
        );
        assert_eq!(said(&a), says);
        assert_eq!(held(&a), before);
    }
    let uv = [[-5e-7, -5e-7], [0.5, 0.], [1.0 + 5e-7, 1.0 + 5e-7]];
    let mesh = stored(&mut a, textured(&v, &[[0, 1, 2, 2]], &uv), "Rounded");
    apply(&mut a, &[&mesh], &side);
    let (_, got, _) = last(&a);
    assert!(
        near(got[0], [2., 0., 0.]) && near(got[2], [2., 0., 3.]),
        "{got:?}"
    );
}

/// A surface made by Plane has trims along its border and is accepted; one with a hole or
/// cut, a polysurface and a curve are refused by name.
#[test]
fn only_whole_surfaces_are_targets() {
    let mut a = app();
    let (v, f, uv) = grid();
    let mesh = stored(&mut a, textured(&v, &f, &uv), "Grid");
    typed(&mut a, "Plane\n1,2,0\n5,4,0\n");
    let plane = a.scene.doc.objects.last().unwrap().clone();
    let Geometry::Brep { faces, .. } = &plane.geometry else {
        panic!("{:?}", plane.geometry)
    };
    assert!(!faces[0].outer_loop.is_empty(), "Plane trims its border");
    apply(&mut a, &[&mesh], &plane.id_string());
    let (_, got, _) = last(&a);
    for (p, [s, t]) in got.iter().zip(&uv) {
        assert!(near(*p, [1.0 + 4.0 * s, 2.0 + 2.0 * t, 0.0]), "{p:?}");
    }

    // A face cut to a triangle, a square with a hole, and two faces joined.
    let ring =
        |at: &[P3]| crate::authority::encode(&Geometry::Curve(crate::geom::polyline(at))).unwrap();
    let square = ring(&[
        [0., 0., 0.],
        [4., 0., 0.],
        [4., 4., 0.],
        [0., 4., 0.],
        [0., 0., 0.],
    ]);
    let corner = ring(&[[1., 1., 0.], [3., 1., 0.], [1., 3., 0.], [1., 1., 0.]]);
    let cut = hd::build::planar_face(&corner, &[]).unwrap();
    let hole = hd::build::planar_face(&square, &[&corner]).unwrap();
    let block = [0., 1.].map(|z| [[0., 0., z], [1., 0., z], [1., 1., z], [0., 1., z]]);
    let block = <[P3; 8]>::try_from(block.concat()).unwrap();
    for (bytes, says) in [
        (cut, "is trimmed"),
        (hole, "is trimmed"),
        (
            hd::build::brep_box(block).unwrap(),
            "is a polysurface or a solid",
        ),
    ] {
        let bad = stored(&mut a, bytes, "Bad");
        let before = held(&a);
        apply(&mut a, &[&mesh], &bad);
        let want = format!("ApplyMesh: {bad} {says}: not implemented yet");
        assert_eq!(said(&a), want);
        assert_eq!(held(&a), before);
    }

    typed(&mut a, "Line\n0,0,0\n1,0,0\n");
    let line = a.scene.doc.objects.last().unwrap().id_string();
    let before = held(&a);
    apply(&mut a, &[&mesh], &line);
    assert_eq!(said(&a), format!("ApplyMesh: {line} is not a surface"));
    apply(&mut a, &[&line], &plane.id_string());
    assert_eq!(said(&a), format!("ApplyMesh: {line} is not a mesh"));
    assert_eq!(held(&a), before);
}

/// Several meshes make one Undo step; the prompts ask for the meshes, then the surface, and
/// both can be clicked. A word that answers nothing is refused.
#[test]
fn meshes_and_the_surface_are_picked_at_the_prompts() {
    let mut a = app();
    typed(&mut a, "Plane\n0,0,0\n4,4,0\n");
    let plane = a.scene.doc.objects.last().unwrap().id_string();
    let (v, f, uv) = grid();
    let moved = |x: f64| -> Vec<P3> {
        let at = |p: &P3| [p[0] + x, p[1] - 10.0, 0.0];
        v.iter().map(at).collect()
    };
    stored(&mut a, textured(&moved(20.0), &f, &uv), "One");
    stored(&mut a, textured(&moved(30.0), &f, &uv), "Two");
    let before = held(&a);
    a.scene.selected.clear();
    let click = |a: &mut App, p: P3| {
        let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
        a.click(x, y);
    };
    typed(&mut a, "ApplyMesh\n");
    assert!(a.prompt().starts_with("Select meshes"), "{}", a.prompt());
    typed(&mut a, "Flip\n");
    assert!(heard(&a, "ApplyMesh: pick objects, then Enter"));
    click(&mut a, [1.0, -9.0, 0.0]);
    click(&mut a, [11.0, -9.0, 0.0]);
    typed(&mut a, "\n");
    assert!(
        a.prompt().starts_with("Select the target surface"),
        "{}",
        a.prompt()
    );
    typed(&mut a, "Flip\n");
    assert!(heard(&a, "ApplyMesh: pick the target surface"));
    assert_eq!(held(&a), before);
    click(&mut a, [1.0, 1.0, 0.0]);
    assert!(a.shapec.is_none(), "{}", a.prompt());
    assert_eq!(said(&a), format!("ApplyMesh: applied 2 meshes to {plane}"));
    let after = held(&a);
    assert_eq!((after.0, after.1.len()), (before.0 + 1, before.1.len() + 2));
}

/// Texture coordinates come from files: a saved mesh keeps them, and so does the new one.
#[test]
fn a_mesh_from_a_file_is_applied() {
    let dir = std::env::temp_dir().join(format!("nw-apply-mesh-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("textured.3dm");
    let mut a = app();
    let side = cylinder(&mut a);
    let (v, f, uv) = grid();
    let mesh = stored(&mut a, textured(&v, &f, &uv), "Grid");
    apply(&mut a, &[&mesh], &side);
    let (id, got, _) = last(&a);
    let doc = &mut a.history.authority.as_mut().unwrap().doc;
    doc.save_3dm_copy(&file).unwrap();
    let read = hd::Document::open_3dm(&file).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(read.mesh_faces(id).unwrap(), (got, f));
    assert_eq!(read.mesh_texture_coordinates(id).unwrap(), uv);
}

/// Acceptance: the command line runs it, it has a help line, and an enabled menu row named
/// for it runs it.
#[test]
fn the_command_line_help_and_a_menu_reach_it() {
    use narwhal_host_chrome::content::MenuRow;
    let mut a = app();
    a.enable_chrome().unwrap();
    let menus = a.hud.chrome.as_ref().unwrap().menus();
    let (_, mesh) = menus.iter().find(|(n, _)| *n == "Mesh").unwrap();
    let here = |rows: &[MenuRow]| {
        rows.iter().any(|r| {
            matches!(r, MenuRow::Item { label, command: Some(c), enabled: true }
                if label == "Apply Mesh to Surface" && c == "applymesh")
        })
    };
    let row = mesh.iter().any(|r| {
        matches!(r, MenuRow::Submenu { label, rows, enabled: true }
            if label == "Mesh Edit" && here(rows))
    });
    let reached = (
        crate::app::HOST_RUN_COMMANDS.contains(&NAME),
        crate::app::HOST_DISPATCH_KEYS.contains(&"applymesh"),
        super::super::shape_cmds::NAMES.contains(&NAME),
        crate::help_lines::HELP.iter().any(|(k, _)| *k == NAME),
        row,
    );
    assert_eq!(reached, (true, true, true, true, true));
}
