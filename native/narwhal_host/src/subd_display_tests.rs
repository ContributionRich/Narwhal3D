// SPDX-License-Identifier: GPL-3.0-or-later
//! A SubD in the host (SubD S5): drawn from its control cage at its limit surface.
//! The SubD is openNURBS' own box (`ON_SubD::CreateSubDBox`), not made from our cage; no
//! owner file holds a SubD, so it stands in for a foreign one.
use super::Geometry;
use crate::app::tests::{app, typed};
use crate::authority::Authority;
use crate::render::{viewport_format, Gpu, Mode, Offscreen, Renderer};
use crate::Scene;
use narwhal_host_document as hd;

type P3 = [f64; 3];

fn close(a: P3, b: P3, tol: f64) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() <= tol)
}

/// A 4 x 4 x 4 SubD box of `counts` faces per side in a saved `.3dm`.
fn saved(name: &str, sharpness: f64) -> (std::path::PathBuf, std::sync::Arc<[u8]>) {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let corners = std::array::from_fn(|i| {
        let (a, b) = ([0, 1, 1, 0][i % 4], [0, 0, 1, 1][i % 4]);
        [4.0 * a as f64, 4.0 * b as f64, 4.0 * (i / 4) as f64]
    });
    let archive: std::sync::Arc<[u8]> = hd::subd::reference_box(&corners, [2, 2, 2], sharpness)
        .unwrap()
        .into();
    let mut doc = hd::Document::new().unwrap();
    let object = doc
        .new_object(archive.clone(), doc.current_layer())
        .unwrap();
    let mut t = doc.begin("SubD");
    t.add_object(object).unwrap();
    t.commit();
    let dir = std::env::temp_dir().join(format!("nw-subd-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("subd.3dm");
    doc.save_3dm(&path).unwrap();
    (path, archive)
}

fn mesh_of(g: &Geometry) -> &narwhal_subd_core::DisplayMesh {
    match g {
        Geometry::SubD(d) => d,
        other => panic!("not drawn as a SubD: {other:?}"),
    }
}

#[test]
fn a_subd_from_a_file_is_drawn_at_its_limit_surface() {
    let (path, archive) = saved("limit", 0.0);
    let (_, shown, lost) = Authority::open_reported(&path).unwrap();
    assert!(lost.is_empty(), "{lost:?}");
    assert_eq!(shown.objects.len(), 1);
    let d = mesh_of(&shown.objects[0].geometry);
    // openNURBS' own limit points of the cage and of its first subdivision.
    for v in hd::subd::limit(&archive, 1).unwrap().iter().flatten() {
        assert!(
            d.positions.iter().any(|&p| close(p, v.limit, 1e-9)),
            "limit point {:?} is not drawn",
            v.limit
        );
    }
    // The smooth box is rounded: no drawn point reaches a corner of the reference box.
    assert!(!d.positions.iter().any(|&p| close(p, [0.0; 3], 0.2)));
    let scene = Scene::new(shown.clone(), 640.0, 480.0);
    assert_eq!(scene.shaded.triangles.len(), d.triangles.len());
    assert_eq!(scene.shaded.positions, d.positions);
    assert_eq!(
        scene.shaded.normals, d.normals,
        "the limit normals shade it"
    );
    // One wire per cage edge (48 in a 2 x 2 x 2 box), all smooth so drawn lighter.
    assert_eq!(scene.wires.offsets.len() - 1, 48);
    assert_eq!(scene.wires.solid_edge, vec![true; 48]);
    let facts = crate::select::facts(&scene.doc, &[]);
    assert_eq!(facts[0].kind, narwhal_command_core::selection::OBJECT_SUBD);
    let (lo, hi) = crate::geom::bounds(&scene.doc.objects[0].geometry).unwrap();
    assert!(
        close(lo, [0.0; 3], 1e-9) && close(hi, [4.0; 3], 1e-9),
        "{lo:?} {hi:?}"
    );
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

/// A creased box is the box: its limit is the cage, its creases drawn in full.
#[test]
fn creases_are_drawn_sharp_and_in_full() {
    let (path, _) = saved("crease", 5.0);
    let (_, shown) = Authority::open(&path).unwrap();
    let d = mesh_of(&shown.objects[0].geometry);
    for corner in [[0.0; 3], [4.0; 3]] {
        assert!(d.positions.iter().any(|&p| close(p, corner, 1e-12)));
    }
    let scene = Scene::new(shown.clone(), 640.0, 480.0);
    let full = scene.wires.solid_edge.iter().filter(|&&s| !s).count();
    assert_eq!(full, 24, "the cube's 12 edges, each two cage edges");
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

/// A SubD the cage record cannot hold is not drawn, and Open says so by name.
#[test]
fn a_semi_sharp_subd_is_not_drawn_and_open_says_why() {
    let (path, _) = saved("semi", 2.0);
    let (_, shown, lost) = Authority::open_reported(&path).unwrap();
    assert!(shown.objects.is_empty());
    assert_eq!(lost.len(), 1, "{lost:?}");
    assert!(
        lost[0].contains("is not drawn") && lost[0].contains("semi-sharp"),
        "{lost:?}"
    );
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn a_headless_frame_shows_the_subd() {
    let (path, _) = saved("frame", 0.0);
    let (_, shown) = Authority::open(&path).unwrap();
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    let Some(dev) = Gpu::new(None, Gpu::instance())
        .map_err(|e| eprintln!("{e}: skipped"))
        .ok()
    else {
        return;
    };
    let frame = |doc: crate::document::Document| {
        let mut scene = Scene::new(doc, 640.0, 480.0);
        scene.maximize(true);
        scene.camera_mut().zoom_extents([0.0; 3], [4.0; 3]);
        let mut cam = *scene.camera();
        (cam.x0, cam.y0) = (0.0, 0.0);
        let mut r = Renderer::new(&dev, viewport_format(&dev));
        r.mode = Mode::Shaded;
        scene.upload(&dev, &mut r);
        let t = Offscreen::new(&dev, cam.width as u32, cam.height as u32);
        r.draw_view(&dev, &cam, Mode::Shaded, &t.color_view, &t.depth_view, true);
        t.read(&dev)
    };
    let empty = frame(crate::document::Document::default());
    let drawn = frame(shown);
    let changed = (empty.chunks(4).zip(drawn.chunks(4)))
        .filter(|(a, b)| a != b)
        .count();
    assert!(changed > drawn.len() / 4 / 20, "{changed} pixels");
}

/// A moved, mirrored or stretched drawn SubD is the drawing of the transformed cage.
#[test]
fn transforming_the_drawing_matches_drawing_the_transformed_cage() {
    let (path, archive) = saved("transform", 0.0);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    let cage = hd::subd::cage_from_archive(&archive).unwrap().cage;
    let drawn =
        |cage: &narwhal_subd_core::Cage| narwhal_subd_core::display_mesh_at(cage, 2).unwrap();
    // Shear, unequal scale and a move; then the same mirrored.
    for sx in [2.0, -2.0] {
        let m = [
            sx, 0.5, 0.0, 10.0, 0.0, 1.0, 0.0, -3.0, 0.0, 0.25, 0.5, 2.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let mut g = Geometry::SubD(std::sync::Arc::new(drawn(&cage)));
        crate::geom::transform(&mut g, &m).unwrap();
        let got = mesh_of(&g);
        let mut moved = cage.clone();
        for v in cage.vertex_ids() {
            let p = crate::geom::apply(&m, cage.point(v).unwrap());
            moved.set_point(v, p).unwrap();
        }
        let want = drawn(&moved);
        // A mirrored cage winds inwards; the drawing stays outward.
        let sign = if sx < 0.0 { -1.0 } else { 1.0 };
        for (k, p) in want.positions.iter().enumerate() {
            assert!(close(got.positions[k], *p, 1e-9), "point {k}");
            let n = want.normals[k].map(|c| c * sign);
            assert!(close(got.normals[k], n, 1e-9), "{sx}: normal {k}");
        }
        for (e, w) in got.edges.iter().zip(&want.edges) {
            assert!(e
                .points
                .iter()
                .zip(&w.points)
                .all(|(a, b)| close(*a, *b, 1e-9)));
        }
        // Triangles wind with their normals.
        for t in &got.triangles {
            let [a, b, c] = t.map(|i| got.positions[i as usize]);
            let (u, v) = (
                [b[0] - a[0], b[1] - a[1], b[2] - a[2]],
                [c[0] - a[0], c[1] - a[1], c[2] - a[2]],
            );
            let face = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            let n = got.normals[t[0] as usize];
            assert!(
                face[0] * n[0] + face[1] * n[1] + face[2] * n[2] > 0.0,
                "{sx}"
            );
        }
    }
    let mut g = Geometry::SubD(std::sync::Arc::new(drawn(&cage)));
    let before = mesh_of(&g).positions[0];
    crate::geom::translate(&mut g, [1.0, 2.0, 3.0]).unwrap();
    let after = mesh_of(&g).positions[0];
    assert!(close(
        after,
        [before[0] + 1.0, before[1] + 2.0, before[2] + 3.0],
        1e-12
    ));
}

/// Move is one Undo step on the document's SubD; the drawing follows it and back.
#[test]
fn move_and_undo_redraw_the_subd() {
    let (path, _) = saved("move", 0.0);
    let (authority, shown) = Authority::open(&path).unwrap();
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    let mut a = app();
    let first = mesh_of(&shown.objects[0].geometry).positions[0];
    a.scene.doc = shown;
    a.history.authority = Some(authority);
    a.scene.rebuild();
    typed(&mut a, "SelSubD\n");
    assert_eq!(a.scene.selected, [0]);
    typed(&mut a, "Move\n0,0,0\n10,0,0\n");
    let point = |a: &crate::app::App| mesh_of(&a.scene.doc.objects[0].geometry).positions[0];
    assert!(close(
        point(&a),
        [first[0] + 10.0, first[1], first[2]],
        1e-9
    ));
    let auth = a.history.authority.as_ref().unwrap();
    let id = auth.doc.object_ids()[0];
    let cage = auth.doc.subd_cage(id).unwrap().cage;
    assert!(cage.vertex_ids().all(|v| cage.point(v).unwrap()[0] >= 10.0));
    typed(&mut a, "Undo\n");
    assert!(close(point(&a), first, 1e-12), "{:?}", point(&a));
}
