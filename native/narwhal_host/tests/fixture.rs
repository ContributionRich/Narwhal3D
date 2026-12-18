// SPDX-License-Identifier: GPL-3.0-or-later
//! End-to-end checks on the openNURBS-written fixture: exact geometry read, display
//! samples on the exact surfaces, offscreen pixels and picking.
#![cfg(has_opennurbs)]

use narwhal_host::document::{self, Document, Geometry};
use narwhal_host::render::{Gpu, Mode, Offscreen, Renderer};
use narwhal_host::Scene;
use std::path::PathBuf;

const W: u32 = 800;
const H: u32 = 500;

static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn fixture() -> Document {
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("nh-fixture-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path: PathBuf = dir.join("fixture.3dm");
    document::write_fixture(&path).unwrap();
    let doc = document::open(&path).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    doc
}

fn id(k: u8) -> String {
    format!("00000000-0000-0000-0000-0000000000{k:02x}")
}

#[test]
fn reads_exact_geometry() {
    let doc = fixture();
    let ids: Vec<String> = doc.objects.iter().map(|o| o.id_string()).collect();
    assert_eq!(ids, [id(1), id(2), id(3), id(4)]);
    let faces = |k: usize| match &doc.objects[k].geometry {
        Geometry::Brep { faces, .. } => (faces.len(), faces.iter().filter(|f| f.planar).count()),
        other => panic!("not a brep: {other:?}"),
    };
    assert_eq!(faces(0), (6, 6), "box");
    assert_eq!(
        faces(1),
        (3, 2),
        "cylinder: 2 planar circles + 1 wrapping surface"
    );
    assert_eq!(faces(2), (1, 0), "sphere");
    match &doc.objects[3].geometry {
        Geometry::Curve(c) => assert_eq!((c.order, c.cvs.len() / 4), (4, 6)),
        other => panic!("not a curve: {other:?}"),
    }
}

#[test]
fn display_samples_lie_on_the_exact_surfaces() {
    let scene = classic(Scene::new(fixture(), W as f64, H as f64));
    let s = &scene.shaded;
    let mut seen = [0usize; 3];
    for (k, t) in s.triangles.iter().enumerate() {
        for &i in t {
            let p = s.positions[i as usize];
            match s.owner[k] {
                1 => {
                    let r = ((p[0] - 25.0).powi(2) + (p[1] - 5.0).powi(2)).sqrt();
                    assert!(r <= 5.0 + 1e-9, "cylinder sample outside: {p:?}");
                    seen[1] += 1;
                }
                2 => {
                    let r = ((p[0] - 45.0).powi(2) + (p[1] - 5.0).powi(2) + (p[2] - 5.0).powi(2))
                        .sqrt();
                    assert!(
                        (r - 5.0).abs() < 1e-9,
                        "sphere sample off the sphere: {p:?} r={r}"
                    );
                    seen[2] += 1;
                }
                _ => seen[0] += 1,
            }
        }
    }
    assert!(seen.iter().all(|&n| n > 0));
}

#[test]
fn curve_wire_samples_are_finite_and_continuous() {
    let scene = classic(Scene::new(fixture(), W as f64, H as f64));
    let w = &scene.wires;
    let k = w.owner.iter().position(|&o| o == 3).expect("curve wire");
    let pts = &w.points[w.offsets[k] as usize..w.offsets[k + 1] as usize];
    assert!(pts.len() > 20);
    for p in pts.windows(2) {
        assert!(
            p[0].iter().chain(p[1].iter()).all(|v| v.is_finite()),
            "{p:?}"
        );
        let d = ((p[1][0] - p[0][0]).powi(2) + (p[1][1] - p[0][1]).powi(2)).sqrt();
        assert!(d < 3.0, "gap {d} at {p:?}");
    }
}

/// The maximized Perspective view looking from the prototype's original direction
/// (these pixel and pick expectations were measured from it).
fn classic(mut scene: Scene) -> Scene {
    scene.maximize(true);
    let (lo, hi) = narwhal_host::tess::bounds(&scene.shaded, &scene.wires).unwrap();
    let cam = scene.camera_mut();
    cam.rotation = narwhal_host::camera::Camera::new(1.0, 1.0).rotation;
    cam.zoom_extents(lo, hi);
    scene
}

fn project(scene: &Scene, p: [f64; 3]) -> (f64, f64) {
    let m = scene.camera().view_projection();
    let v = [p[0], p[1], p[2], 1.0];
    let row = |r: usize| (0..4).map(|k| m[r * 4 + k] * v[k]).sum::<f64>();
    let w = row(3);
    (
        (row(0) / w + 1.0) * W as f64 / 2.0,
        (1.0 - row(1) / w) * H as f64 / 2.0,
    )
}

fn render(mode: Mode) -> (Scene, Vec<u8>) {
    let scene = classic(Scene::new(fixture(), W as f64, H as f64));
    let gpu = Gpu::new(None, Gpu::instance()).expect("a GPU adapter (hardware or software)");
    let mut renderer = Renderer::new(&gpu, narwhal_host::render::viewport_format(&gpu));
    renderer.mode = mode;
    scene.upload(&gpu, &mut renderer);
    let target = Offscreen::new(&gpu, W, H);
    renderer.draw(&gpu, scene.camera(), &target.color_view, &target.depth_view);
    let pixels = target.read(&gpu);
    (scene, pixels)
}

fn pixel(pixels: &[u8], (x, y): (f64, f64)) -> [u8; 3] {
    let i = (y as usize * W as usize + x as usize) * 4;
    [pixels[i], pixels[i + 1], pixels[i + 2]]
}

/// The channel `c` clearly dominates the other two.
fn dominant(p: [u8; 3], c: usize) -> bool {
    (0..3).all(|k| k == c || p[c] as i32 > p[k] as i32 + 40)
}

fn near(pixels: &[u8], at: (f64, f64), want: impl Fn([u8; 3]) -> bool) -> bool {
    (-2..=2).any(|dy| (-2..=2).any(|dx| want(pixel(pixels, (at.0 + dx as f64, at.1 + dy as f64)))))
}

const BOX: [f64; 3] = [5.0, 5.0, 5.0];
const CYLINDER: [f64; 3] = [25.0, 5.0, 5.0];
const SPHERE: [f64; 3] = [45.0, 5.0, 5.0];
/// The fixture curve at t = 1.5 (B-spline with knots 0,0,0,1,2,3,3,3).
const CURVE_MID: [f64; 3] = [25.0, -15.0, 0.0];

fn orange(p: [u8; 3]) -> bool {
    p[0] > 180 && (90..=150).contains(&p[1]) && p[2] < 60
}

#[test]
fn shaded_frame_shows_each_solid_in_its_colour_and_the_curve() {
    let (scene, px) = render(Mode::Shaded);
    assert!(dominant(pixel(&px, project(&scene, BOX)), 0), "box red");
    assert!(
        dominant(pixel(&px, project(&scene, CYLINDER)), 1),
        "cylinder green"
    );
    assert!(
        dominant(pixel(&px, project(&scene, SPHERE)), 2),
        "sphere blue"
    );
    assert!(
        near(&px, project(&scene, CURVE_MID), orange),
        "curve wire drawn"
    );
    let corner = pixel(&px, (3.0, (H - 3) as f64));
    assert!(
        (0..3).all(|c| !dominant(corner, c)),
        "background is neutral: {corner:?}"
    );
    // Silhouette: just outside the sphere is background, just inside is blue.
    let (sx, sy) = project(&scene, SPHERE);
    let (_, top) = project(&scene, [45.0, 5.0, 10.0]);
    let radius_px = sy - top;
    assert!(radius_px > 10.0, "sphere is visible at a useful size");
    assert!(dominant(pixel(&px, (sx, sy - radius_px * 0.8)), 2));
    assert!(!dominant(pixel(&px, (sx, sy - radius_px * 1.6)), 2));
}

#[test]
fn wireframe_frame_is_hollow_with_edges_drawn() {
    let (scene, px) = render(Mode::Wireframe);
    assert!(
        !dominant(pixel(&px, project(&scene, BOX)), 0),
        "box interior not filled"
    );
    assert!(
        !dominant(pixel(&px, project(&scene, SPHERE)), 2),
        "sphere interior not filled"
    );
    let red = |p: [u8; 3]| dominant(p, 0) && p[1] < 60;
    assert!(
        near(&px, project(&scene, [5.0, 0.0, 10.0]), red),
        "box top edge drawn"
    );
    let green = |p: [u8; 3]| dominant(p, 1);
    assert!(
        near(&px, project(&scene, [30.0, 5.0, 10.0]), green),
        "cylinder top circle drawn"
    );
    assert!(near(&px, project(&scene, CURVE_MID), orange), "curve drawn");
}

#[test]
fn picking_returns_the_object_under_the_cursor() {
    let scene = classic(Scene::new(fixture(), W as f64, H as f64));
    let pick = |p: [f64; 3]| {
        let (x, y) = project(&scene, p);
        scene
            .pick(x, y)
            .map(|h| (scene.doc.objects[h.object as usize].id_string(), h.by_wire))
    };
    // Face centres: the box top (the box centre lies on its front vertical edge here).
    assert_eq!(pick([5.0, 5.0, 10.0]), Some((id(1), false)));
    assert_eq!(pick(CYLINDER), Some((id(2), false)));
    assert_eq!(pick(SPHERE), Some((id(3), false)));
    assert_eq!(pick(CURVE_MID), Some((id(4), true)));
    // A visible box edge picks the box by its wire.
    assert_eq!(pick([5.0, 0.0, 10.0]), Some((id(1), true)));
    // Empty space picks nothing.
    assert_eq!(scene.pick(3.0, (H - 3) as f64), None);
    // Wireframe: no faces, so a click inside the sphere outline (seam far away) misses.
    let (x, y) = project(&scene, SPHERE);
    let empty = Default::default();
    assert_eq!(
        narwhal_host::pick::pick(scene.camera(), &empty, &scene.wires, x, y),
        None
    );
    // Occlusion: in wireframe the box top centre hits a (back) edge; shaded, that edge is
    // hidden by the top face, so the face is picked.
    let (x, y) = project(&scene, [5.0, 5.0, 10.0]);
    let wire = narwhal_host::pick::pick(scene.camera(), &empty, &scene.wires, x, y);
    assert_eq!(wire.map(|h| (h.object, h.by_wire)), Some((0, true)));
    assert_eq!(
        scene.pick(x, y).map(|h| (h.object, h.by_wire)),
        Some((0, false))
    );
}
