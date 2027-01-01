// SPDX-License-Identifier: GPL-3.0-or-later
//! Display work stays O(changed) on a many-object document (MEASURED 200 objects: each
//! scene upload ~130 ms on the UI thread, Gumball drag frames starved), and every
//! cheaper path draws the same pixels as the full rebuild it replaces.
use super::*;
use crate::app::tests::{app, typed};
use crate::app::App;

fn test_device() -> Option<Gpu> {
    Gpu::new(None, Gpu::instance())
        .map_err(|e| eprintln!("{e}: skipped"))
        .ok()
}

/// Boxes, spheres, cylinders and circles in a grid, every one selected.
fn scene(n: usize) -> App {
    let mut a = app();
    for k in 0..n {
        let (x, y) = ((k % 8) as f64 * 2.5 - 9.0, (k / 8) as f64 * 2.5 - 6.0);
        let cmd = match k % 4 {
            0 => format!("Box\n{x},{y},0\n{},{},0\n1\n", x + 1.0, y + 1.0),
            1 => format!("Cylinder\n{x},{y},0\n0.8\n2\n"),
            2 => format!("Sphere\n{x},{y},1\n0.9\n"),
            _ => format!("Circle\n{x},{y},0\n0.7\n"),
        };
        typed(&mut a, &cmd);
    }
    assert_eq!(a.scene.doc.objects.len(), n, "{:?}", a.hud.cmd.transcript());
    a.scene.selected = (0..n as u32).collect();
    a.sync();
    a
}

fn draw(dev: &Gpu, r: &Renderer, cam: &Camera) -> Vec<u8> {
    let mut cam = *cam;
    cam.x0 = 0.0;
    cam.y0 = 0.0;
    let t = Offscreen::new(dev, cam.width as u32, cam.height as u32);
    r.draw_view(dev, &cam, Mode::Shaded, &t.color_view, &t.depth_view, true);
    t.read(dev)
}

/// Pixels whose channels differ by more than `tol` levels.
fn differing(a: &[u8], b: &[u8], tol: u8) -> usize {
    assert_eq!(a.len(), b.len());
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(p, q)| p.iter().zip(*q).any(|(x, y)| x.abs_diff(*y) > tol))
        .count()
}

/// A move, a turn about Z and a non-uniform scale (normals need the cofactors).
const DRAG: [f64; 16] = {
    let (c, s) = (0.9396926207859084, 0.3420201433256687); // 20 degrees
    [
        1.3 * c,
        -s,
        0.0,
        1.5, //
        1.3 * s,
        c,
        0.0,
        -0.5, //
        0.0,
        0.0,
        0.7,
        0.25, //
        0.0,
        0.0,
        0.0,
        1.0,
    ]
};

const IDENTITY: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

/// A Gumball move's preview drawn unmoved under the drag matrix (`vs_model`) shows the
/// same pixels as the triangles moved on the CPU and uploaded (the old per-move path).
#[test]
fn the_matrix_preview_draws_the_moved_triangles() {
    let Some(dev) = test_device() else { return };
    let a = scene(24);
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut r);
    let cam = *a.scene.camera();
    let colors = a.scene.colors(Mode::Shaded, false);
    let none = draw(&dev, &r, &cam);
    let sel = &a.scene.selected;
    r.set_preview(
        &dev,
        &crate::preview::transformed(&a.scene.shaded, sel, &DRAG),
        Some(&colors),
    );
    r.set_preview_matrix(None);
    let cpu = draw(&dev, &r, &cam);
    r.set_preview(
        &dev,
        &crate::preview::transformed(&a.scene.shaded, sel, &IDENTITY),
        Some(&colors),
    );
    r.set_preview_matrix(Some(DRAG));
    let gpu_moved = draw(&dev, &r, &cam);
    let px = cam.width as usize * cam.height as usize;
    let shown = differing(&none, &cpu, 8);
    assert!(
        shown * 50 > px,
        "fixture: the preview covers {shown} of {px} pixels"
    );
    let off = differing(&cpu, &gpu_moved, 3);
    assert!(
        off * 1000 <= px,
        "the matrix preview differs from the moved triangles at {off} of {px} pixels"
    );
}

/// The shifted model matrix maps shifted mesh points as the world matrix maps world
/// points, and its normal matrix moves normals as `preview::transformed` does.
#[test]
fn the_shifted_model_is_the_world_matrix_about_the_origin() {
    let origin = [3.0, -2.0, 1.5];
    let (model, normal) = shifted_model(&DRAG, origin);
    let col = |m: &[f32; 16], v: [f64; 4]| -> [f64; 3] {
        std::array::from_fn(|r| (0..4).map(|c| m[c * 4 + r] as f64 * v[c]).sum())
    };
    let mut shaded = Shaded::default();
    for (p, n) in [
        ([1.0, 2.0, 3.0], [0.0, 0.6, 0.8]),
        ([-4.0, 0.5, 2.0], [1.0, 0.0, 0.0]),
        ([0.0, 0.0, -1.0], [0.0, 0.0, 1.0]),
    ] {
        shaded.positions.push(p);
        shaded.normals.push(n);
    }
    shaded.triangles.push([0, 1, 2]);
    shaded.owner.push(0);
    shaded.tint.push(None);
    let want = crate::preview::transformed(&shaded, &[0], &DRAG);
    for k in 0..3 {
        let p = shaded.positions[k];
        let s = col(
            &model,
            [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2], 1.0],
        );
        let w = want.positions[k];
        for i in 0..3 {
            assert!((s[i] + origin[i] - w[i]).abs() < 1e-5, "{k}: {s:?} {w:?}");
        }
        let n = shaded.normals[k];
        let m = col(&normal, [n[0], n[1], n[2], 0.0]);
        let l = (m[0] * m[0] + m[1] * m[1] + m[2] * m[2]).sqrt();
        for i in 0..3 {
            assert!((m[i] / l - want.normals[k][i]).abs() < 1e-5, "{k}: {m:?}");
        }
    }
}

/// Redrawing a pane whose camera did not move (a Gumball drag, a hover, another pane
/// orbiting) rebuilds no silhouette; a camera change or an upload rebuilds that pane's.
#[test]
fn silhouettes_rebuild_only_for_changed_panes() {
    let Some(dev) = test_device() else { return };
    let mut a = scene(16);
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut r);
    let cam = *a.scene.camera();
    let first = draw(&dev, &r, &cam);
    assert_eq!(r.silhouette_builds.get(), 1);
    for _ in 0..5 {
        assert_eq!(
            draw(&dev, &r, &cam),
            first,
            "a reused silhouette draws the same"
        );
    }
    assert_eq!(
        r.silhouette_builds.get(),
        1,
        "an unmoved pane rebuilt its silhouettes"
    );
    let mut moved = cam;
    moved.orbit(0.2, 0.1);
    draw(&dev, &r, &moved);
    assert_eq!(r.silhouette_builds.get(), 2, "a moved camera must rebuild");
    draw(&dev, &r, &cam);
    assert_eq!(
        r.silhouette_builds.get(),
        3,
        "the pane's old camera is not kept"
    );
    // A new upload (a selection change) invalidates every pane.
    a.scene.selected.truncate(3);
    a.scene.upload(&dev, &mut r);
    let fewer = draw(&dev, &r, &cam);
    assert_eq!(r.silhouette_builds.get(), 4);
    let mut fresh = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut fresh);
    assert_eq!(
        draw(&dev, &fresh, &cam),
        fewer,
        "the reused renderer draws as a new one"
    );
}

/// With every object selected the selected outline reuses the scene upload's per-owner
/// edges (no triangle scanned) and they are exactly the scanned outline.
#[test]
fn the_selected_outline_reuses_the_cached_edges() {
    let Some(dev) = test_device() else { return };
    let a = scene(24);
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut r);
    assert_eq!(r.selected_outline_work, 0, "all-selected scanned triangles");
    let colors = a.scene.colors(Mode::Shaded, true);
    // In each object's rim order (sorted into facing clusters).
    let want: Vec<_> =
        selected_outline_groups(&a.scene.shaded, &a.scene.selected, &colors, r.origin)
            .0
            .into_iter()
            .flat_map(|(g, c)| Rims::new(g).edges.into_iter().map(move |e| (e, c)))
            .collect();
    assert_eq!(
        want.len(),
        selected_outline(&a.scene.shaded, &a.scene.selected, &colors, r.origin).len()
    );
    assert!(want.len() > 100, "fixture: {} rim edges", want.len());
    let got: Vec<_> = r.selected_edges().map(|(g, c)| (g.clone(), c)).collect();
    assert_eq!(got, want);
    // An owner the upload did not draw (a drag-hidden one shows no rim; a Picture is
    // scanned): set_selected_outline after a skipped upload scans only that owner.
    let mut skip = vec![false; a.scene.doc.objects.len()];
    skip[2] = true;
    r.set_scene_skipping(
        &dev,
        r.origin,
        &a.scene.shaded,
        &a.scene.colors(Mode::Shaded, false),
        &skip,
    );
    r.set_selected_outline(&a.scene.shaded, &a.scene.selected, &colors);
    let one = a.scene.shaded.owner.iter().filter(|o| **o == 2).count() as u64;
    assert_eq!(
        r.selected_outline_work, one,
        "only the skipped owner is scanned"
    );
    let got: Vec<_> = r.selected_edges().map(|(g, c)| (g.clone(), c)).collect();
    assert_eq!(got, want);
}

/// A second upload of an unchanged scene re-hulls no ground shadow, and the Rendered
/// pane draws the same as a new renderer's.
#[test]
fn an_unchanged_upload_rehulls_no_shadow() {
    let Some(dev) = test_device() else { return };
    let a = scene(24);
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut r);
    let work = r.hull_cache.hull_work;
    assert!(work > 0);
    a.scene.upload(&dev, &mut r);
    assert_eq!(r.hull_cache.hull_work, work, "an unchanged scene re-hulled");
    assert_eq!(
        r.hull_cache.shadow_builds, 1,
        "an unchanged scene rebuilt its shadow"
    );
    let mut cam = *a.scene.camera();
    cam.x0 = 0.0;
    cam.y0 = 0.0;
    let render = |r: &Renderer| {
        let t = Offscreen::new(&dev, cam.width as u32, cam.height as u32);
        r.draw_view(
            &dev,
            &cam,
            Mode::Rendered,
            &t.color_view,
            &t.depth_view,
            true,
        );
        t.read(&dev)
    };
    let mut fresh = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut fresh);
    assert_eq!(render(&r), render(&fresh));
}

/// Grids of selected solids: `boxes` boxes then `spheres` spheres.
fn solids(boxes: usize, spheres: usize) -> App {
    let mut a = app();
    for k in 0..boxes + spheres {
        let (x, y) = ((k % 8) as f64 * 2.5 - 9.0, (k / 8) as f64 * 2.5 - 6.0);
        let cmd = if k < boxes {
            format!("Box\n{x},{y},0\n{},{},0\n1\n", x + 1.0, y + 1.0)
        } else {
            format!("Sphere\n{x},{y},1\n0.9\n")
        };
        typed(&mut a, &cmd);
    }
    assert_eq!(a.scene.doc.objects.len(), boxes + spheres);
    a.scene.selected = (0..(boxes + spheres) as u32).collect();
    a.sync();
    a
}

/// An orbiting Wireframe pane of selected solids (#1599): each frame rebuilds that pane's
/// silhouettes only, from the edges that can be silhouettes -- a box's flat faces give
/// none -- re-outlines and re-hulls nothing, and stays inside a frame budget.
#[test]
fn an_orbit_frame_searches_only_curved_rims_within_budget() {
    let Some(dev) = test_device() else { return };
    const FRAMES: u64 = 60;
    let orbit = |a: &App| {
        let mut r = Renderer::new(&dev, viewport_format(&dev));
        a.scene.upload(&dev, &mut r);
        let (outlined, hulled) = (r.outline_cache.edge_work, r.hull_cache.hull_work);
        let mut cam = *a.scene.camera();
        cam.x0 = 0.0;
        cam.y0 = 0.0;
        let t = Offscreen::new(&dev, cam.width as u32, cam.height as u32);
        let mut times = Vec::new();
        for _ in 0..FRAMES {
            cam.orbit(4.0, 0.0);
            let begun = std::time::Instant::now();
            r.draw_view(
                &dev,
                &cam,
                Mode::Wireframe,
                &t.color_view,
                &t.depth_view,
                true,
            );
            dev.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            times.push(begun.elapsed());
        }
        assert_eq!(
            r.silhouette_builds.get(),
            FRAMES,
            "one build per orbit frame"
        );
        assert_eq!(r.outline_cache.edge_work, outlined, "an orbit re-outlined");
        assert_eq!(r.hull_cache.hull_work, hulled, "an orbit re-hulled");
        times.sort();
        (r.silhouette_edges.get() / FRAMES, times[times.len() / 2])
    };
    // Boxes only: every face is planar, so no edge can turn into a silhouette.
    let (edges, _) = orbit(&solids(16, 0));
    assert_eq!(
        edges, 0,
        "an orbit searched a box's flat faces for silhouettes"
    );
    // Spheres: their rims are searched (in Wireframe and as the selection).
    let (curved, _) = orbit(&solids(0, 8));
    assert!(curved > 1000, "fixture: {curved} sphere rim edges a frame");
    let (_, median) = orbit(&solids(48, 8));
    // OURS: a generous budget (MEASURED ~1 ms a frame here on a laptop GPU); it fails
    // when per-frame work grows by orders of magnitude, not on a busy machine.
    assert!(
        median < std::time::Duration::from_millis(50),
        "an orbit frame took {median:?}"
    );
}

/// The facing test on the packed planes (`n . c - n . eye`) finds the silhouettes the
/// direct `n . (c - eye)` test finds.
#[test]
fn packed_rim_planes_find_the_direct_silhouettes() {
    let Some(dev) = test_device() else { return };
    let a = solids(2, 6);
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut r);
    // Wireframe's (unlifted) groups: a silhouette's line runs between the edge's ends.
    let parts = OwnModes::default().parts(Mode::Wireframe.into());
    let groups: Vec<_> = r
        .silhouette_groups(&RimPass::of(&parts)[0])
        .into_iter()
        .filter(|g| !g.4)
        .collect();
    assert!(groups.iter().map(|g| g.0.len()).sum::<usize>() > 1000);
    let key = |p: [f32; 3], q: [f32; 3]| {
        let k = |v: [f32; 3]| v.map(f32::to_bits);
        if k(p) < k(q) {
            (k(p), k(q))
        } else {
            (k(q), k(p))
        }
    };
    for (k, parallel) in [(0, false), (1, false), (2, true), (3, false)] {
        let mut cam = *a.scene.camera();
        cam.orbit(37.0 * k as f64, 11.0 * k as f64);
        let (e, o) = (cam.eye(), r.origin);
        let eye = [0, 1, 2].map(|i| (e[i] - o[i]) as f32);
        let f = cam.forward().map(|v| v as f32);
        let got: std::collections::HashSet<_> = silhouette_vertices(&groups, eye, f, parallel)
            .chunks(AA_LINE_CORNERS.len())
            .map(|v| key(v[0].pos, v[0].other))
            .collect();
        let facing = |n: [f32; 3], c: [f32; 3]| -> f32 {
            let d = if parallel {
                f
            } else {
                [c[0] - eye[0], c[1] - eye[1], c[2] - eye[2]]
            };
            n[0] * d[0] + n[1] * d[1] + n[2] * d[2]
        };
        let direct: std::collections::HashSet<_> = groups
            .iter()
            .flat_map(|g| g.0.iter())
            .filter(|g| {
                facing(g.normals[0], g.centres[0]) * facing(g.normals[1], g.centres[1]) < 0.0
            })
            .map(|g| key(g.ends[0], g.ends[1]))
            .collect();
        // Rounding may decide an edge lying exactly edge-on either way.
        let differ = got.symmetric_difference(&direct).count();
        assert!(
            differ <= direct.len() / 200 + 1,
            "view {k}: {differ} of {} silhouette edges differ from the direct test",
            direct.len()
        );
        assert!(
            direct.len() > 10,
            "fixture: view {k} shows {} silhouette edges",
            direct.len()
        );
    }
}

/// Each group with its clusters merged into one that bounds nothing: the one-by-one scan.
fn unclustered<'a>(
    groups: &[SilhouetteGroup<'a>],
    whole: &'a [Vec<RimCluster>],
) -> Vec<SilhouetteGroup<'a>> {
    groups
        .iter()
        .zip(whole)
        .map(|(g, w)| (g.0, g.1, &w[..], g.3, g.4))
        .collect()
}

/// An orbit of curved solids (#1599: 200 filleted boxes, 0.84 million rim edges tested
/// one by one every frame): the view tests only the rim edges in clusters it may see
/// turn, finds exactly the silhouettes the one-by-one scan finds, and a line mode's
/// orbit frame does the same within a frame budget.
#[test]
fn an_orbit_tests_only_rim_clusters_that_can_turn() {
    let Some(dev) = test_device() else { return };
    let a = solids(4, 28);
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut r);
    let parts = OwnModes::default().parts(Mode::Wireframe.into());
    let groups = r.silhouette_groups(&RimPass::of(&parts)[0]);
    let whole: Vec<Vec<RimCluster>> = groups
        .iter()
        .map(|g| {
            let mut k = RimCluster::of(g.0);
            k.cos = -1.0;
            if g.0.is_empty() {
                vec![]
            } else {
                vec![k]
            }
        })
        .collect();
    let plain = unclustered(&groups, &whole);
    let total: usize = groups.iter().map(|g| g.0.len()).sum();
    assert!(total > 20_000, "fixture: {total} rim edges");
    let mut cam = *a.scene.camera();
    for k in 0..24 {
        cam.orbit(15.0, 7.0 * (k % 5) as f64 - 14.0);
        let (e, o) = (cam.eye(), r.origin);
        let eye = [0, 1, 2].map(|i| (e[i] - o[i]) as f32);
        let f = cam.forward().map(|v| v as f32);
        for parallel in [false, true] {
            let (got, tested) = silhouette_scan(&groups, eye, f, parallel);
            let (want, all) = silhouette_scan(&plain, eye, f, parallel);
            assert_eq!(all, total);
            assert!(!want.is_empty(), "fixture: view {k} shows silhouettes");
            let bytes = |v: &[LineVertex]| bytemuck::cast_slice::<_, u8>(v).to_vec();
            assert!(
                bytes(&got) == bytes(&want),
                "view {k} parallel={parallel}: the clusters lost silhouettes"
            );
            assert!(
                tested * 3 < total,
                "view {k} parallel={parallel}: tested {tested} of {total} rim edges"
            );
        }
    }
    // A line mode's orbit: its silhouettes are searched the same way, its creases once.
    const FRAMES: u64 = 30;
    let mut cam = *a.scene.camera();
    cam.x0 = 0.0;
    cam.y0 = 0.0;
    let t = Offscreen::new(&dev, cam.width as u32, cam.height as u32);
    let mut times = Vec::new();
    let (searched0, tested0) = (r.silhouette_edges.get(), r.silhouette_tested.get());
    for _ in 0..FRAMES {
        cam.orbit(4.0, 0.0);
        let begun = std::time::Instant::now();
        r.draw_view(
            &dev,
            &cam,
            Mode::Technical,
            &t.color_view,
            &t.depth_view,
            true,
        );
        dev.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        times.push(begun.elapsed());
    }
    let searched = r.silhouette_edges.get() - searched0;
    let tested = r.silhouette_tested.get() - tested0;
    assert!(
        searched >= FRAMES * total as u64 / 2,
        "fixture: {searched} searched"
    );
    assert!(
        tested * 3 < searched,
        "a line mode tested {tested} of {searched} rim edges"
    );
    times.sort();
    let median = times[times.len() / 2];
    // OURS: generous (MEASURED a few ms a frame here); fails when per-frame work grows by
    // orders of magnitude, not on a busy machine.
    assert!(
        median < std::time::Duration::from_millis(40),
        "a line-mode orbit frame took {median:?}"
    );
}
