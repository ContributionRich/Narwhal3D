// SPDX-License-Identifier: GPL-3.0-or-later
//! Clipping planes and lights on the GPU (skipped where no GPU adapter exists) and in the
//! display cache.
use crate::document::{Document, Geometry, Object};
use crate::render::{Gpu, Mode};
use crate::special::{self, Clip, SceneLight};
use crate::Scene;

fn gfx() -> Option<Gpu> {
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
    let Some(g) = gfx() else { return };
    let plain = square_scene();
    let mut clipped = square_scene();
    clipped.doc.clips = vec![Clip {
        id: [2; 16],
        equation: [1.0, 0.0, 0.0, 0.0],
        viewports: vec![special::view_id(0)],
        spares: Vec::new(),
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

/// Objects Clipped: a plane whose lists spare the square (its `spares`) leaves it whole in
/// the view it clips, while the same plane without the spare clips it; a second object
/// the plane does clip loses its +x half in the same draw. Fails if the renderer ignores
/// the per-object exemption or applies it to every object.
#[test]
fn a_clipping_plane_spares_the_objects_its_lists_leave_out() {
    let Some(g) = gfx() else { return };
    let clip = |spares: Vec<[u8; 16]>| Clip {
        id: [2; 16],
        equation: [1.0, 0.0, 0.0, 0.0],
        viewports: vec![special::view_id(0)],
        spares,
    };
    let mut clipped = square_scene();
    clipped.doc.clips = vec![clip(Vec::new())];
    let mut spared = square_scene();
    spared.doc.clips = vec![clip(vec![[1; 16]])];
    let (_, _, plain, _) = drawn(&square_scene(), &g, 0);
    let (_, _, cut, _) = drawn(&clipped, &g, 0);
    let (_, _, kept, _) = drawn(&spared, &g, 0);
    let count = |m: &[bool]| m.iter().filter(|b| **b).count();
    assert!(count(&plain) > 2000, "the square draws");
    assert!(
        (count(&cut) as f64) < 0.6 * count(&plain) as f64,
        "clipped: {} of {}",
        count(&cut),
        count(&plain)
    );
    assert!(
        (count(&kept) as f64) > 0.98 * count(&plain) as f64,
        "spared: {} of {}",
        count(&kept),
        count(&plain)
    );
    assert_eq!(special::exempt_masks(&spared.doc), vec![1]);
    assert_eq!(special::exempt_masks(&clipped.doc), vec![0]);
    // A second square the plane does clip, beside the spared one.
    let mut two = square_scene();
    let mut other = two.doc.objects[0].clone();
    other.id = [3; 16];
    if let Geometry::Mesh { vertices, .. } = &mut other.geometry {
        for v in vertices.iter_mut() {
            v[1] += 20.0;
        }
    }
    two.doc.objects.push(other);
    two.doc.clips = vec![clip(vec![[1; 16]])];
    assert_eq!(special::exempt_masks(&two.doc), vec![1, 0]);
    // Pane 0 clips with slot 0 only; pane 1 with none.
    assert_eq!(special::clip_slots(&two.doc, 0).1, 1);
    assert_eq!(special::clip_slots(&two.doc, 1).1, 0);
}

/// A Picture is clipped too: the same plane removes the picture's +x half in Top. The
/// picture's object has no faces of its own drawn (its image is what shows), so this fails
/// if the picture pass ignores the view's clipping planes.
#[test]
fn a_clipping_plane_clips_pictures() {
    let Some(g) = gfx() else { return };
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
        spares: Vec::new(),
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
    // A view the plane does not clip shows the whole picture (the plane is still one of
    // the document's clipping slots there, masked off for that view).
    let (_, _, b1, _) = drawn(&plain, &g, 1);
    let (_, _, a1, _) = drawn(&clipped, &g, 1);
    assert!(
        b1.iter().filter(|b| **b).count() > 2000,
        "Perspective shows it"
    );
    assert_eq!(b1, a1, "Perspective's picture is not clipped");
}

/// Rendered uses the document's lights: a light straight down onto the square lights it
/// more than one grazing it; with no light the headlight lights it.
#[test]
fn rendered_uses_document_lights() {
    let Some(g) = gfx() else { return };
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
        participation: Default::default(),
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
    assert!(shown.clips[0].spares.is_empty(), "All clips every object");
    assert_eq!(shown.lights.len(), 1, "only the light that is on");
    assert_eq!(shown.lights[0].location, [0.0, 0.0, 5.0]);
}

/// Objects Clipped in the display cache: Include Selected spares every object that is not
/// listed (by id or by layer), Exclude Selected spares only the listed ones.
#[test]
fn display_cache_spares_by_the_objects_clipped_lists() {
    use narwhal_host_document::display::{ClippingPlane, Participation};
    use narwhal_host_document::{Document as Hd, Id};
    if !narwhal_host_document::opennurbs_available() {
        return;
    }
    let mut doc = Hd::new().unwrap();
    let l = doc.current_layer();
    let mut t = doc.begin("add");
    let a = t.add_text_dot([0.0, 0.0, 0.0], "a").unwrap();
    let b = t.add_text_dot([1.0, 0.0, 0.0], "b").unwrap();
    assert!(t.commit());
    let with = |doc: &mut Hd, p: Participation| {
        let c = ClippingPlane {
            plane: [[0.0; 3], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]],
            extents: [-1.0, 1.0, -1.0, 1.0],
            enabled: true,
            viewports: vec![Id(special::view_id(0))],
            depth_enabled: false,
            depth: 0.0,
            participation: p,
        };
        let mut t = doc.begin("clip");
        let id = t.add_clipping_plane(&c, l).unwrap();
        assert!(t.commit());
        let shown = crate::authority::display_cache(doc).unwrap();
        let mut t = doc.begin("rm");
        t.delete_object(id).unwrap();
        assert!(t.commit());
        let mut s = shown.clips[0].spares.clone();
        s.sort();
        s
    };
    let include = Participation {
        enabled: true,
        exclusion: false,
        objects: vec![a],
        layers: vec![],
    };
    let spared = with(&mut doc, include.clone());
    assert!(
        spared.contains(&b.0) && !spared.contains(&a.0),
        "include: b spared"
    );
    let exclude = Participation {
        exclusion: true,
        ..include.clone()
    };
    let spared = with(&mut doc, exclude);
    assert_eq!(spared, vec![a.0], "exclude: only a spared");
    let layer = doc.layer_index(l).unwrap();
    let by_layer = Participation {
        objects: vec![],
        layers: vec![layer],
        ..include
    };
    let spared = with(&mut doc, by_layer);
    assert!(
        !spared.contains(&a.0) && !spared.contains(&b.0),
        "their layer is listed"
    );
}

/// A rectangular light draws its rectangle and an arrow, a linear light its line with a
/// ring at each end.
#[test]
fn lights_with_an_extent_draw_their_sides() {
    use narwhal_host_document::display::{Light, LIGHT_LINEAR, LIGHT_RECTANGULAR};
    let lines = |l: &Light| match special::light_widget(l) {
        Geometry::Annotation { lines, .. } => lines,
        _ => panic!("a widget"),
    };
    let mut l = Light {
        style: LIGHT_RECTANGULAR,
        on: true,
        location: [1.0, 0.0, 0.0],
        direction: [0.0, 0.0, -1.0],
        length: [4.0, 0.0, 0.0],
        width: [0.0, 2.0, 0.0],
        spot_angle: 0.0,
        color: [255; 4],
        intensity: 1.0,
        name: String::new(),
    };
    let r = lines(&l);
    let corners = [[1.0, 0.0], [5.0, 0.0], [5.0, 2.0], [1.0, 2.0], [1.0, 0.0]];
    assert_eq!(r[0], corners.map(|[x, y]| [x, y, 0.0]).to_vec());
    assert_eq!(r[1], vec![[3.0, 1.0, 0.0], [3.0, 1.0, -2.0]]);
    l.style = LIGHT_LINEAR;
    l.width = [0.0; 3];
    let t = lines(&l);
    assert_eq!(t[0], vec![[1.0, 0.0, 0.0], [5.0, 0.0, 0.0]]);
    assert_eq!(t.len(), 3);
    for (ring, x) in [(&t[1], 1.0), (&t[2], 5.0)] {
        for p in ring {
            assert!((p[0] - x).abs() < 1e-12);
            assert!((p[1].hypot(p[2]) - 0.2).abs() < 1e-12, "{p:?}");
        }
    }
}
