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

/// [`scene`] with the side of its second cylinder cut to a triangle: a trim that is no
/// rectangle of its parameters.
fn scene_with_a_triangle(count: usize) -> Option<Scene> {
    let mut shown = scene(count)?.doc;
    let Geometry::Brep { faces, .. } = &mut shown.objects[4].geometry else {
        panic!("the solids are breps here");
    };
    let side = faces.iter_mut().find(|f| !f.planar).expect("a side");
    let [u, v] = [0, 1].map(|k| {
        let at = tess::surface_params(&side.surface, k);
        [at[0], at[at.len() - 1]]
    });
    let corners = [[u[0], v[0]], [u[1], v[0]], [u[1], v[1]]];
    let line = |k: usize| {
        let (a, b) = (corners[k], corners[(k + 1) % 3]);
        crate::document::NurbsCurve {
            order: 2,
            rational: false,
            knots: vec![0.0, 1.0],
            cvs: vec![a[0], a[1], 0.0, 1.0, b[0], b[1], 0.0, 1.0],
        }
    };
    side.uv_loops = vec![(0..3).map(line).collect()];
    Some(Scene::new(shown, 1280.0, 800.0))
}

/// The picture of one view of the scene.
fn shot(dev: &Gpu, s: &Scene, mode: Mode, mut cam: crate::camera::Camera) -> Vec<u8> {
    let mut r = Renderer::new(dev, viewport_format(dev));
    r.mode = mode;
    s.upload(dev, &mut r);
    (cam.x0, cam.y0) = (0.0, 0.0);
    let t = Offscreen::new(dev, cam.width as u32, cam.height as u32);
    r.draw_view(dev, &cam, mode, &t.color_view, &t.depth_view, true);
    t.read(dev)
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
    let (Some(dev), Some(mut s)) = (test_device(), scene_with_a_triangle(12)) else {
        return;
    };
    the_outline_close_up_is_where_the_surface_ends(&dev);
    let views = 0..s.views.len();
    let modes = [Mode::Shaded, Mode::Wireframe];
    let shots = |s: &Scene| -> Vec<Vec<u8>> {
        let one = |k: usize| modes.map(|m| shot(&dev, s, m, s.views[k].camera));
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

/// Close up the outline of a cylinder's side runs down the middle of the picture, half way
/// between two points of the coarsest grid, where a mesh not refined for this view falls
/// short of the surface by many pixels. No pixel row may be more than one pixel off.
fn the_outline_close_up_is_where_the_surface_ends(dev: &Gpu) {
    const PPU: f64 = 4000.0;
    let mut s = scene(2).unwrap();
    let (centre, height) = ([4.0, 1.0], 1.5);
    let Geometry::Brep { faces, .. } = &s.doc.objects[1].geometry else {
        panic!("the solids are breps here");
    };
    let side = faces.iter().find(|f| !f.planar).expect("a side");
    let at = [0, 1].map(|k| tess::surface_params(&side.surface, k));
    let point = |u, v| tess::surface_grid(&side.surface, &[u], &[v]).unwrap()[0][0];
    // The middle of a step around the cylinder that faces away from the box beside it.
    let (out, short) = (0..2)
        .flat_map(|k| at[k].windows(2).map(move |w| (k, w[0], w[1])))
        .find_map(|(k, a, b)| {
            let on = |t: f64| {
                if k == 0 {
                    point(t, at[1][0])
                } else {
                    point(at[0][0], t)
                }
            };
            let (p, q, m) = (on(a), on(b), on((a + b) / 2.0));
            let short = (m[0] - (p[0] + q[0]) / 2.0).hypot(m[1] - (p[1] + q[1]) / 2.0);
            let out = [m[0] - centre[0], m[1] - centre[1]];
            (short > 1e-6 && out[0] > 0.9).then_some((out, short))
        })
        .expect("a step around the cylinder");
    assert!(short * PPU > 5.0, "the measure: {} pixels", short * PPU);
    let mut cam = s.views[0].camera;
    cam.parallel = true;
    cam.target = [centre[0] + out[0], centre[1] + out[1], height / 2.0];
    // The Front view turned about z until `out` points to the right.
    let half = out[1].atan2(out[0]) / 2.0;
    let (c, k) = (half.cos() / 2f64.sqrt(), half.sin() / 2f64.sqrt());
    cam.rotation = [c, c, k, k];
    cam.distance *= cam.pixels_per_unit() / PPU;
    let ppu = cam.pixels_per_unit();
    assert!((ppu / PPU - 1.0).abs() < 1e-6, "{ppu}");
    let exact = crate::exact::Cache::default();
    s.shaded = tess::shade(&s.doc, &exact, crate::exact::TOLERANCE_PX / ppu).into();
    let now = shot(dev, &s, Mode::Shaded, cam);
    s.shaded = Shaded::default().into();
    s.wires = Default::default();
    let ink = ink(&now, &shot(dev, &s, Mode::Shaded, cam));
    let width = cam.width as u32 as usize;
    let ends: Vec<i64> = ink
        .chunks_exact(width)
        .map(|row| row.iter().rposition(|&i| i > 6).map_or(-1, |x| x as i64))
        .collect();
    let (least, most) = (ends.iter().min().unwrap(), ends.iter().max().unwrap());
    let middle = width as i64 / 2;
    println!("close up: the outline ends at pixels {least} to {most} of {width}");
    assert!(
        *least >= middle - 2 && *most <= middle,
        "the outline ends at pixels {least} to {most}, the surface at {middle}"
    );
}

/// The grid's border follows the edges it shares with the solid's other faces: every point
/// of an exact edge lies within the screen tolerance of the border drawn there, at every
/// scale, so the grid leaves no crack along its neighbours that could be seen. At the
/// scene's own scale the border the neighbours draw and the grid's agree both ways.
#[test]
fn the_grid_meets_the_faces_around_it() {
    let Some(s) = scene(12) else { return };
    let far = |p: &tess::P3, line: &[[tess::P3; 2]]| {
        line.iter()
            .map(|[a, b]| {
                let [ab, ap] = [b, p].map(|q| [0, 1, 2].map(|k| q[k] - a[k]));
                let dot = |x: [f64; 3], y: [f64; 3]| x[0] * y[0] + x[1] * y[1] + x[2] * y[2];
                let t = (dot(ap, ab) / dot(ab, ab).max(1e-300)).clamp(0.0, 1.0);
                let d = [0, 1, 2].map(|k| ap[k] - t * ab[k]);
                dot(d, d).sqrt()
            })
            .fold(f64::INFINITY, f64::min)
    };
    let own = s.max_ppu();
    let mut met = 0;
    for ppu in [own, 500.0, 4000.0] {
        let tol = crate::exact::TOLERANCE_PX / ppu;
        // The four solids of each kind differ in their height only.
        for o in &s.doc.objects[..3] {
            let Geometry::Brep { faces, .. } = &o.geometry else {
                panic!("the solids are breps here");
            };
            let (flat, curved): (Vec<_>, Vec<_>) = faces.iter().partition(|f| f.planar);
            let flat_edges = || flat.iter().flat_map(|f| &f.outer_loop);
            let drawn: Vec<_> = flat.iter().flat_map(|f| border(f, tol)).collect();
            for f in curved {
                let grid = border(f, tol);
                // The edges both faces have: the same ends and the same middle.
                let of_the_grid = |c: &&crate::document::NurbsCurve| {
                    let ends = |c| {
                        let p = tess::sample_curve(c, 0.0);
                        [p[0], p[p.len() / 2], p[p.len() - 1]]
                    };
                    let same =
                        |p: tess::P3, q: tess::P3| (0..3).all(|k| (p[k] - q[k]).abs() < 1e-9);
                    let [a, m, b] = ends(c);
                    f.outer_loop.iter().any(|e| {
                        let [p, n, q] = ends(e);
                        same(m, n) && (same(a, p) && same(b, q) || same(a, q) && same(b, p))
                    })
                };
                let shared: Vec<_> = flat_edges().filter(of_the_grid).collect();
                assert!(shared.len() >= 2, "{} shared edges", shared.len());
                for p in shared.iter().flat_map(|c| tess::sample_curve(c, 2.0 * ppu)) {
                    let d = far(&p, &grid);
                    assert!(d <= tol, "{ppu}: {p:?} is {} pixels off", d * ppu);
                    met += 1;
                }
                if ppu == own {
                    for p in grid.iter().flatten() {
                        let d = far(p, &drawn);
                        assert!(d <= tol, "{p:?} is {} pixels off its neighbours", d * ppu);
                    }
                }
            }
        }
    }
    assert!(met > 1000, "{met} points");
}

/// The edges of a face's display mesh that only one of its triangles has.
fn border(f: &crate::document::Face, tol: f64) -> Vec<[tess::P3; 2]> {
    let mut out = Shaded::default();
    tess::shade_face(f, tol, 0, &mut out);
    let mut count = std::collections::BTreeMap::new();
    for t in &out.triangles {
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            *count.entry((a.min(b), a.max(b))).or_insert(0) += 1;
        }
    }
    let once = count.into_iter().filter(|(_, n)| *n == 1);
    once.map(|((a, b), _)| [a, b].map(|k| out.positions[k as usize]))
        .collect()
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
