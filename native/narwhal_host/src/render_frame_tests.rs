// SPDX-License-Identifier: GPL-3.0-or-later
//! What a frame with many solids costs and shows (#1264), on the solids of
//! `cargo bench --bench frame_time`, which measures its time.
use super::*;
use crate::document::Geometry;
use crate::{tess, Scene};

#[path = "../benches/frame_time/fixture.rs"]
mod fixture;

fn scene(count: usize) -> Option<Scene> {
    narwhal_host_document::opennurbs_available().then(|| {
        let shown = crate::authority::display_cache(&fixture::document(count)).unwrap();
        Scene::new(shown, 1280.0, 800.0)
    })
}

fn test_device() -> Option<Gpu> {
    Gpu::new(None, Gpu::instance())
        .map_err(|e| eprintln!("{e}: skipped"))
        .ok()
}

/// The solids' mesh as it was before: every trimmed face cut up by [`tess::trimmed_face`].
fn cut_up(scene: &Scene, tol: f64) -> Shaded {
    let mut out = Shaded::default();
    for (owner, _, geometry, tint) in tess::flatten(&scene.doc) {
        let Geometry::Brep { faces, .. } = geometry else {
            panic!("the solids are breps here");
        };
        for f in faces {
            let at = [0, 1].map(|k| tess::surface_params(&f.surface, k));
            match (f.planar, tess::trimmed_face(f, &at[0], &at[1], tol)) {
                (false, Some((v, t))) => out.push_mesh(&v, &t, owner),
                _ => tess::shade_face(f, tol, owner, &mut out),
            }
        }
        out.tint.resize(out.owner.len(), tint);
    }
    out
}

/// A cylinder and a filleted box take a few hundred triangles, not thousands, so 2,000 of
/// them fit into the GPU's buffers.
#[test]
fn a_solid_takes_few_triangles() {
    let Some(s) = scene(30) else { return };
    let before = cut_up(&s, 0.0).triangles.len();
    assert!(before > 3000 * 30, "the measure: {before}");
    let now = s.shaded.triangles.len();
    assert!(now < 250 * 30, "{now} triangles for 30 solids");
}

/// The lighter mesh shows the same picture in every view, shaded and as wires.
#[test]
fn the_lighter_mesh_draws_the_same_picture() {
    let (Some(dev), Some(mut s)) = (test_device(), scene(12)) else {
        return;
    };
    let shot = |s: &Scene, mode: Mode, k: usize| {
        let mut r = Renderer::new(&dev, viewport_format(&dev));
        r.mode = mode;
        s.upload(&dev, &mut r);
        let mut cam = s.views[k].camera;
        (cam.x0, cam.y0) = (0.0, 0.0);
        let t = Offscreen::new(&dev, cam.width as u32, cam.height as u32);
        r.draw_view(&dev, &cam, mode, &t.color_view, &t.depth_view, true);
        t.read(&dev)
    };
    let views = 0..s.views.len();
    let modes = [Mode::Shaded, Mode::Wireframe];
    let shots = |s: &Scene| -> Vec<Vec<u8>> {
        let one = |k| modes.map(|m| shot(s, m, k));
        views.clone().flat_map(one).collect()
    };
    let now = shots(&s);
    let tol = crate::exact::TOLERANCE_PX / s.max_ppu();
    s.shaded = cut_up(&s, tol).into();
    let before = shots(&s);
    s.shaded = Shaded::default().into();
    let empty = shots(&s);
    // Pixels more than six levels apart, as the display mode goldens count them.
    let apart = |a: &[u8], b: &[u8]| {
        let pairs = a.chunks_exact(4).zip(b.chunks_exact(4));
        pairs
            .filter(|(p, q)| p.iter().zip(*q).any(|(x, y)| x.abs_diff(*y) > 6))
            .count()
    };
    for (i, (now, before)) in now.iter().zip(&before).enumerate() {
        let (view, mode) = (&s.views[i / 2], modes[i % 2]);
        let what = format!("{} {}", view.name, mode.name());
        let (px, width) = (now.len() / 4, view.camera.width as u32 as usize);
        let (shown, off) = (apart(now, &empty[i]), apart(now, before));
        println!("{what}: {shown} of {px} pixels show the solids, {off} differ");
        if mode == Mode::Wireframe {
            // An outline goes along the triangles, so it moves by a part of a pixel, and
            // where the slivers drew it several times over it was darker. No line comes,
            // goes or moves further than to the next pixel; a line's end may be a pixel
            // off (1% of the lines' pixels, a lost outline is five times that).
            let [now, before] = [now, before].map(|p| ink(p, &empty[i]));
            let few = |n: usize| n * 100 <= shown;
            assert!(few(strayed(&now, &before, width)), "{what}: new lines");
            assert!(few(strayed(&before, &now, width)), "{what}: lost lines");
        } else {
            assert!(shown * 50 > px, "{what}: the solids are there");
            assert!(off * 1000 <= px, "{what}: {off} of {px} pixels differ");
        }
    }
}

/// How far each pixel of `a` is from the picture without the solids.
fn ink(a: &[u8], empty: &[u8]) -> Vec<u8> {
    let far = |(p, q): (&[u8], &[u8])| p.iter().zip(q).map(|(x, y)| x.abs_diff(*y)).max();
    let pairs = a.chunks_exact(4).zip(empty.chunks_exact(4));
    pairs.map(|p| far(p).unwrap()).collect()
}

/// Pixels with clear ink in `a` that have none in `b`, there or right beside it.
fn strayed(a: &[u8], b: &[u8], width: usize) -> usize {
    let height = a.len() / width;
    let near = |i: usize| {
        let (x, y) = (i % width, i / width);
        (y.saturating_sub(1)..(y + 2).min(height))
            .flat_map(|v| (x.saturating_sub(1)..(x + 2).min(width)).map(move |u| (u, v)))
            .any(|(u, v)| b[v * width + u] > 32)
    };
    (0..a.len()).filter(|&i| a[i] > 64 && !near(i)).count()
}

/// The device takes buffers as large as the adapter does: the triangles of 2,000 solids can
/// be more than wgpu's default of 256 MB, and drawing them ended the app.
#[test]
fn large_buffers_are_allowed_where_the_adapter_has_them() {
    let Some(dev) = test_device() else { return };
    let limit = dev.device.limits().max_buffer_size;
    assert_eq!(limit, dev.adapter().limits().max_buffer_size);
    let size = limit.min(300 << 20);
    let _buffer = dev.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size,
        usage: wgpu::BufferUsages::VERTEX,
        mapped_at_creation: false,
    });
    assert_eq!(dev.errors().count(), 0, "{size} bytes");
}
