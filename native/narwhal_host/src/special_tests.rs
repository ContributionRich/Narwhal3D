// SPDX-License-Identifier: GPL-3.0-or-later
//! Clipping planes and lights on the GPU (skipped where no GPU adapter exists) and in the
//! display cache.
use crate::document::{Document, Geometry, Object};
use crate::render::{Gpu, Mode};
use crate::special::{self, Clip, SceneLight};
use crate::Scene;

fn gpu() -> Option<Gpu> {
    Gpu::new(None, Gpu::instance())
        .map_err(|e| eprintln!("{e}: skipped"))
        .ok()
}

/// A 10 x 10 square mesh at z = 0 about the origin, every view zoomed to it.
fn square_scene() -> Scene {
    scene(true)
}

fn scene(square: bool) -> Scene {
    let doc = Document {
        objects: vec![Object {
            id: [1; 16],
            color: [200, 60, 60, 255],
            geometry: Geometry::Mesh {
                vertices: vec![
                    [-5.0, -5.0, 0.0],
                    [5.0, -5.0, 0.0],
                    [5.0, 5.0, 0.0],
                    [-5.0, 5.0, 0.0],
                ],
                triangles: vec![[0, 1, 2], [0, 2, 3]],
            },
        }]
        .into_iter()
        .filter(|_| square)
        .collect(),
        ..Default::default()
    };
    let mut s = Scene::new(doc, 400.0, 400.0);
    for v in &mut s.views {
        v.camera.zoom_extents([-6.0, -6.0, -1.0], [6.0, 6.0, 1.0]);
    }
    s
}

/// The pixels of view `k` that differ from the same view with nothing in it (the
/// background and grid), as a mask.
fn drawn(s: &Scene, g: &Gpu, k: usize) -> (u32, u32, Vec<bool>, Vec<u8>) {
    let (w, h, rgba, _) = s.render_readback(g, k).unwrap();
    let mut empty = scene(false);
    empty.views[k].mode = s.views[k].mode;
    let (_, _, bg, _) = empty.render_readback(g, k).unwrap();
    let mask = rgba
        .chunks_exact(4)
        .zip(bg.chunks_exact(4))
        .map(|(p, q)| (0..3).any(|c| (p[c] as i32 - q[c] as i32).abs() > 24))
        .collect();
    (w, h, mask, rgba)
}

/// A clipping plane (normal +x through the origin) assigned to the Top view removes the
/// square's pixels on its +x side there, keeps the -x side, and leaves the other views as
/// they were.
#[test]
fn a_clipping_plane_removes_pixels_on_its_clipped_side_in_its_view_only() {
    let Some(g) = gpu() else { return };
    let plain = square_scene();
    let mut clipped = square_scene();
    clipped.doc.clips = vec![Clip {
        id: [2; 16],
        equation: [1.0, 0.0, 0.0, 0.0],
        viewports: vec![special::view_id(0)],
    }];
    let (w, _, before, _) = drawn(&plain, &g, 0);
    let (_, _, after, _) = drawn(&clipped, &g, 0);
    let col = |i: usize| (i as u32 % w) as f64;
    let cols: Vec<f64> = (0..before.len()).filter(|&i| before[i]).map(col).collect();
    let mid = (cols.iter().cloned().fold(f64::MAX, f64::min)
        + cols.iter().cloned().fold(f64::MIN, f64::max))
        / 2.0;
    let (mut left, mut right, mut kept_left, mut kept_right) = (0, 0, 0, 0);
    for i in 0..before.len() {
        if !before[i] {
            continue;
        }
        // Top: screen right is +x; the square spans the middle of the view.
        let r = col(i) > mid + 2.0;
        let l = col(i) < mid - 2.0;
        if r {
            right += 1;
            kept_right += after[i] as u32;
        } else if l {
            left += 1;
            kept_left += after[i] as u32;
        }
    }
    assert!(
        left > 1000 && right > 1000,
        "the square is drawn: {left} {right}"
    );
    assert!(
        kept_left as f64 > 0.98 * left as f64,
        "-x kept: {kept_left}/{left}"
    );
    assert!(
        kept_right as f64 <= 0.02 * right as f64,
        "+x clipped: {kept_right}/{right}"
    );
    // Another view the plane does not name is untouched.
    let (_, _, b1, _) = drawn(&plain, &g, 2);
    let (_, _, a1, _) = drawn(&clipped, &g, 2);
    assert_eq!(b1, a1, "Front is not clipped");
}

/// A Picture is clipped too: the same plane removes the picture's +x half in Top. The
/// picture's object has no faces of its own drawn (its image is what shows), so this fails
/// if the picture pass ignores the view's clipping planes.
#[test]
fn a_clipping_plane_clips_pictures() {
    let Some(g) = gpu() else { return };
    let picture = || {
        let mut s = square_scene();
        let c = [
            [-5.0, -5.0, 0.0],
            [5.0, -5.0, 0.0],
            [5.0, 5.0, 0.0],
            [-5.0, 5.0, 0.0],
        ];
        s.doc.pictures.insert(
            [1; 16],
            std::sync::Arc::new(crate::document::Picture {
                corners: c,
                width: 2,
                height: 2,
                rgba: [40u8, 200, 40, 255].repeat(4),
            }),
        );
        s
    };
    let plain = picture();
    let mut clipped = picture();
    clipped.doc.clips = vec![Clip {
        id: [2; 16],
        equation: [1.0, 0.0, 0.0, 0.0],
        viewports: vec![special::view_id(0)],
    }];
    let (w, _, before, rgba) = drawn(&plain, &g, 0);
    let (_, _, after, _) = drawn(&clipped, &g, 0);
    // The picture's green shows (not the object's red faces).
    let green = rgba
        .chunks_exact(4)
        .filter(|p| p[1] > 120 && p[0] < 120)
        .count();
    assert!(green > 2000, "the picture is drawn: {green}");
    let col = |i: usize| (i as u32 % w) as f64;
    let cols: Vec<f64> = (0..before.len()).filter(|&i| before[i]).map(col).collect();
    let mid = (cols.iter().cloned().fold(f64::MAX, f64::min)
        + cols.iter().cloned().fold(f64::MIN, f64::max))
        / 2.0;
    let (mut left, mut right, mut kept_left, mut kept_right) = (0u32, 0u32, 0u32, 0u32);
    for i in (0..before.len()).filter(|&i| before[i]) {
        if col(i) > mid + 2.0 {
            right += 1;
            kept_right += after[i] as u32;
        } else if col(i) < mid - 2.0 {
            left += 1;
            kept_left += after[i] as u32;
        }
    }
    assert!(left > 1000 && right > 1000, "drawn: {left} {right}");
    assert!(
        kept_left as f64 > 0.98 * left as f64,
        "-x kept: {kept_left}/{left}"
    );
    assert!(
        kept_right as f64 <= 0.02 * right as f64,
        "+x clipped: {kept_right}/{right}"
    );
}

/// Rendered uses the document's lights: a light straight down onto the square lights it
/// more than one grazing it; with no light the headlight lights it.
#[test]
fn rendered_uses_document_lights() {
    let Some(g) = gpu() else { return };
    let mean = |s: &Scene| {
        let (_, _, mask, rgba) = drawn(s, &g, 0);
        let (sum, n) = mask
            .iter()
            .enumerate()
            .filter(|(_, m)| **m)
            .fold((0.0f64, 0.0f64), |(t, n), (i, _)| {
                (t + rgba[i * 4] as f64, n + 1.0)
            });
        sum / n.max(1.0)
    };
    let lit = |dir: [f64; 3]| {
        let mut s = square_scene();
        s.views[0].mode = Mode::Rendered;
        s.doc.lights = vec![SceneLight {
            style: narwhal_host_document::display::LIGHT_DIRECTIONAL,
            location: [0.0; 3],
            direction: dir,
            spot_angle: 0.0,
            color: [1.0; 3],
        }];
        s
    };
    let down = mean(&lit([0.0, 0.0, -1.0]));
    let n = (1.0f64 + 0.05 * 0.05).sqrt();
    let grazing = mean(&lit([1.0 / n, 0.0, -0.05 / n]));
    assert!(down > grazing + 40.0, "down {down} grazing {grazing}");
}

/// The display cache: an enabled clipping plane clips exactly the views it names (by the
/// host's view ids), a disabled one none; a light that is on lights Rendered, one that is
/// off does not; both draw as widgets.
#[test]
fn display_cache_collects_planes_and_lights() {
    use narwhal_host_document::display::{ClippingPlane, Light, LIGHT_POINT};
    use narwhal_host_document::{Document as Hd, Id};
    if !narwhal_host_document::opennurbs_available() {
        return;
    }
    let mut doc = Hd::new().unwrap();
    let plane = |enabled| ClippingPlane {
        plane: [[0.0; 3], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]],
        extents: [-1.0, 1.0, -1.0, 1.0],
        enabled,
        viewports: vec![Id(special::view_id(1))],
        depth_enabled: false,
        depth: 0.0,
    };
    let light = |on| Light {
        style: LIGHT_POINT,
        on,
        location: [0.0, 0.0, 5.0],
        direction: [0.0, 0.0, -1.0],
        length: [0.0; 3],
        width: [0.0; 3],
        spot_angle: 0.0,
        color: [255; 4],
        intensity: 1.0,
        name: String::new(),
    };
    let l = doc.current_layer();
    let mut t = doc.begin("add");
    t.add_clipping_plane(&plane(true), l).unwrap();
    t.add_clipping_plane(&plane(false), l).unwrap();
    t.add_light(&light(true), l).unwrap();
    t.add_light(&light(false), l).unwrap();
    assert!(t.commit());
    let shown = crate::authority::display_cache(&doc).unwrap();
    assert_eq!(shown.objects.len(), 4, "all four draw");
    assert!(shown
        .objects
        .iter()
        .all(|o| matches!(&o.geometry, Geometry::Annotation { lines, .. } if !lines.is_empty())));
    assert_eq!(shown.clips.len(), 1, "only the enabled plane clips");
    assert_eq!(special::view_clips(&shown, 1), vec![[1.0, 0.0, 0.0, 0.0]]);
    assert!(
        special::view_clips(&shown, 0).is_empty(),
        "Top is not named"
    );
    assert_eq!(shown.lights.len(), 1, "only the light that is on");
    assert_eq!(shown.lights[0].location, [0.0, 0.0, 5.0]);
}
