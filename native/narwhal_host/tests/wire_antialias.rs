// SPDX-License-Identifier: GPL-3.0-or-later
//! Curves draw anti-aliased like today's app (ui.py `SMOOTH_LINES`: a 1 px line with
//! a 1 px coverage fringe, aa_line.*.glsl). An aliased line is a staircase: the ink
//! centre of each pixel column jumps by whole pixels, so it strays up to half a pixel
//! from the true line. A smooth line's coverage moves its column centre sub-pixel.
use narwhal_host::{
    document::{Document, Geometry, NurbsCurve, Object},
    render::Gpu,
    Scene,
};

fn line(a: [f64; 3], b: [f64; 3]) -> Object {
    Object {
        id: [7; 16],
        color: [0, 0, 0, 255],
        geometry: Geometry::Curve(NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
            rational: false,
        }),
    }
}

fn lum(p: &[u8]) -> f64 {
    0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64
}

/// RMS distance (pixels) of each column's ink centre from the best straight line, over
/// the middle of the drawn line, and the mean ink pixels per column.
fn staircase_rms(w: u32, h: u32, px: &[u8]) -> (f64, f64, usize) {
    let bg = lum(&px[0..4]);
    let (mut xs, mut cs, mut inks) = (Vec::new(), Vec::new(), 0.0);
    for x in (w / 4)..(3 * w / 4) {
        let (mut sw, mut sy) = (0.0, 0.0);
        for y in 0..h {
            let i = ((y * w + x) * 4) as usize;
            let ink = ((bg - lum(&px[i..i + 4])) / bg).max(0.0);
            if ink > 0.02 {
                sw += ink;
                sy += ink * y as f64;
            }
        }
        if sw > 0.0 {
            xs.push(x as f64);
            cs.push(sy / sw);
            inks += sw;
        }
    }
    let n = xs.len() as f64;
    let (mx, my) = (xs.iter().sum::<f64>() / n, cs.iter().sum::<f64>() / n);
    let sxy: f64 = xs.iter().zip(&cs).map(|(x, y)| (x - mx) * (y - my)).sum();
    let sxx: f64 = xs.iter().map(|x| (x - mx) * (x - mx)).sum();
    let k = sxy / sxx;
    let rms = (xs
        .iter()
        .zip(&cs)
        .map(|(x, y)| (y - my - k * (x - mx)).powi(2))
        .sum::<f64>()
        / n)
        .sqrt();
    (rms, inks / n, xs.len())
}

#[test]
fn a_shallow_curve_is_drawn_anti_aliased_not_as_a_staircase() {
    let Ok(gpu) = Gpu::new(None, Gpu::instance()) else {
        panic!("offscreen GPU required");
    };
    let mut s = Scene::new(
        Document {
            objects: vec![line([-8.0, -0.7, 0.0], [8.0, 0.9, 0.0])],
            ..Default::default()
        },
        640.0,
        480.0,
    );
    let top = s
        .views
        .iter()
        .position(|v| v.name == "Top")
        .expect("Top view");
    s.views[top].grid.show_grid = false;
    s.views[top].grid.show_grid_axes = false;
    let (w, h, px) = s.capture(&gpu, top).expect("capture");
    let (rms, ink, cols) = staircase_rms(w, h, &px);
    eprintln!("columns={cols} rms={rms:.4} px ink/column={ink:.3}");
    assert!(cols as u32 > w / 3, "the line crosses the measured columns");
    // MEASURED (RTX 3080, Vulkan): the 4x-MSAA hardware line 0.079 px; the
    // anti-aliased quad 0.003 px.
    assert!(
        rms < 0.03,
        "curve column centres stray {rms:.3} px from straight: aliased staircase"
    );
    // A 1 px line: about one pixel of ink per column, never a smeared band.
    assert!((0.6..1.8).contains(&ink), "ink per column {ink:.3}");
}

/// Parity QA #7: a default-layer (black) solid face seen straight on in a Shaded Top
/// view is today's grey, not a light grey. MEASURED: today's flat box face 148 in every
/// parallel view (parity gum/kinds 03).
#[cfg(feature = "exact")]
#[test]
fn a_face_on_shaded_face_is_todays_mid_grey() {
    let gpu = Gpu::new(None, Gpu::instance()).expect("offscreen GPU");
    let quad = Object {
        id: [8; 16],
        color: [0, 0, 0, 255],
        geometry: Geometry::Solid(narwhal_host::exact::Source::Recipe(
            r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#.into(),
        )),
    };
    let mut s = Scene::new(
        Document {
            objects: vec![quad],
            ..Default::default()
        },
        640.0,
        480.0,
    );
    let top = s.views.iter().position(|v| v.name == "Top").unwrap();
    s.views[top].mode = narwhal_host::render::Mode::Shaded;
    s.views[top].grid.show_grid = false;
    s.views[top].grid.show_grid_axes = false;
    let (w, h, px) = s.capture(&gpu, top).expect("capture");
    // The face: the commonest colour that is not the background.
    let _ = h;
    let bg = &px[0..3];
    let mut count = std::collections::HashMap::<[u8; 3], usize>::new();
    for q in px.chunks(4).filter(|q| &q[..3] != bg) {
        *count.entry([q[0], q[1], q[2]]).or_default() += 1;
    }
    let (face, n) = count.into_iter().max_by_key(|e| e.1).expect("a face");
    assert!(n as u32 > w * 4, "the face covers an area ({n} px)");
    let p = &face[..];
    eprintln!("face-on grey {p:?}");
    assert!(
        p.iter().all(|&v| (145..=151).contains(&(v as i32))),
        "face-on Shaded grey {p:?}, today 148 (MEASURED box faces in Top/Front/Right)"
    );
}

/// Parity QA #9: Ghosted faces hide the grid behind them like today's (faces at half
/// alpha write depth); the grid must not draw across a ghosted face.
#[cfg(feature = "exact")]
#[test]
fn ghosted_faces_hide_the_grid_behind_them() {
    let gpu = Gpu::new(None, Gpu::instance()).expect("offscreen GPU");
    let mut s = Scene::new(
        Document {
            objects: vec![Object {
                id: [9; 16],
                color: [0, 0, 0, 255],
                geometry: Geometry::Solid(narwhal_host::exact::Source::Recipe(
                    r#"{"kind":"box","dx":10,"dy":10,"dz":10,"xform":[1,0,0,-5,0,1,0,-5,0,0,1,0,0,0,0,1]}"#
                        .into(),
                )),
            }],
            ..Default::default()
        },
        640.0,
        480.0,
    );
    let top = s.views.iter().position(|v| v.name == "Top").unwrap();
    s.views[top].mode = narwhal_host::render::Mode::Ghosted;
    s.views[top]
        .camera
        .zoom_extents([-5.0, -5.0, 0.0], [5.0, 5.0, 10.0]);
    let (w, h, px) = s.capture(&gpu, top).expect("capture");
    if let Ok(path) = std::env::var("NW_DUMP") {
        let f = std::fs::File::create(path).unwrap();
        let mut e = png::Encoder::new(f, w, h);
        e.set_color(png::ColorType::Rgba);
        e.write_header().unwrap().write_image_data(&px).unwrap();
    }
    // A quarter of the face, clear of its edges (Top: the face spans the middle).
    let (cx, cy) = (w / 2 - 30, h / 2 - 30);
    let mut block = Vec::new();
    for y in cy - 15..cy + 15 {
        for x in cx - 15..cx + 15 {
            let i = ((y * w + x) * 4) as usize;
            block.push([px[i] as i32, px[i + 1] as i32, px[i + 2] as i32]);
        }
    }
    let mut sorted = block.clone();
    sorted.sort();
    let mode = sorted[sorted.len() / 2];
    let off = block
        .iter()
        .filter(|p| (0..3).any(|k| (p[k] - mode[k]).abs() > 6))
        .count();
    eprintln!(
        "ghosted face {mode:?}, {off} of {} pixels off it",
        block.len()
    );
    assert!(
        off < 10,
        "grid lines drawn across the ghosted face ({off} px)"
    );
}

/// Parity sweep: a sphere shades smooth across its seam and poles like today's display
/// mesh (no crease where the face's u = 0 / 2 pi copies meet), while a box keeps sharp
/// edges between its faces.
#[cfg(feature = "exact")]
#[test]
fn display_normals_are_smooth_across_seams_and_sharp_between_faces() {
    let scene = |json: &str| {
        Scene::new(
            Document {
                objects: vec![Object {
                    id: [3; 16],
                    color: [0, 0, 0, 255],
                    geometry: Geometry::Solid(narwhal_host::exact::Source::Recipe(json.into())),
                }],
                ..Default::default()
            },
            640.0,
            480.0,
        )
    };
    // The largest angle (degrees) between normals of vertices at the same place.
    let worst = |s: &Scene| {
        let sh = &s.shaded;
        let mut by: std::collections::HashMap<[i64; 3], Vec<[f64; 3]>> = Default::default();
        for (p, n) in sh.positions.iter().zip(&sh.normals) {
            by.entry(p.map(|v| (v * 1e6).round() as i64))
                .or_default()
                .push(*n);
        }
        let mut w = 0.0f64;
        for ns in by.values() {
            for a in ns {
                for b in ns {
                    let d = (a[0] * b[0] + a[1] * b[1] + a[2] * b[2]).clamp(-1.0, 1.0);
                    w = w.max(d.acos().to_degrees());
                }
            }
        }
        w
    };
    let sphere = worst(&scene(r#"{"kind":"sphere","radius":5}"#));
    let cube = worst(&scene(r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#));
    eprintln!("sphere worst {sphere:.2} deg, box worst {cube:.2} deg");
    assert!(sphere < 1.0, "sphere seam creases by {sphere:.1} deg");
    assert!(cube > 80.0, "box edges stay sharp ({cube:.1} deg)");
}

/// Parity sweep: today's Shaded is Blender Workbench with studio.sl (three view-space
/// lights, specular), not a headlight. MEASURED profile of today's default-grey sphere
/// in Top below. (An earlier version of this test held 181 / 169 / 111, numbers taken
/// from a one-light fit rather than from today's pixels.)
#[cfg(feature = "exact")]
#[test]
fn a_shaded_sphere_is_lit_like_todays_studio_light() {
    let gpu = Gpu::new(None, Gpu::instance()).expect("offscreen GPU");
    let mut s = Scene::new(
        Document {
            objects: vec![Object {
                id: [4; 16],
                color: [0, 0, 0, 255],
                geometry: Geometry::Solid(narwhal_host::exact::Source::Recipe(
                    r#"{"kind":"sphere","radius":5}"#.into(),
                )),
            }],
            ..Default::default()
        },
        // Today's Top pane at 1920 x 1200 (752 x 488): the +4 px sample offsets below
        // are pixels, so they only hit today's normals on a disc of today's size. (At
        // 640 x 480 the disc is 54 px and 4 px is 0.07 of its radius: the samples land
        // on other normals, and the exact studio.sl port reads 8-9 levels off.)
        1508.0,
        980.0,
    );
    let top = s.views.iter().position(|v| v.name == "Top").unwrap();
    s.views[top].mode = narwhal_host::render::Mode::Shaded;
    s.views[top].grid.show_grid = false;
    s.views[top].grid.show_grid_axes = false;
    s.views[top].camera.zoom_extents([-5.0; 3], [5.0; 3]);
    let (w, h, px) = s.capture(&gpu, top).expect("capture");
    // The disc: pixels unlike the background, its centre and radius from its area.
    let bg = [px[0], px[1], px[2]];
    let (mut n, mut sx, mut sy) = (0f64, 0f64, 0f64);
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            if (0..3).any(|k| (px[i + k] as i32 - bg[k] as i32).abs() > 12) {
                n += 1.0;
                sx += x as f64;
                sy += y as f64;
            }
        }
    }
    let (cx, cy, r) = (sx / n, sy / n, (n / std::f64::consts::PI).sqrt());
    let grey = |u: f64| {
        // 4 px off the equator and meridian isocurves the native view draws.
        let i = ((((cy + 4.0) as u32) * w + (cx + u * r + 4.0) as u32) * 4) as usize;
        px[i] as i32
    };
    // MEASURED today (parity shade/sphere 01-sphere, Top, same +4 px offsets).
    let today = [(-0.8, 188), (-0.4, 182), (0.0, 146), (0.4, 113), (0.8, 92)];
    let got: Vec<i32> = today.iter().map(|&(u, _)| grey(u)).collect();
    eprintln!("sphere profile {got:?}, today {today:?}");
    for (&(u, t), g) in today.iter().zip(&got) {
        assert!((g - t).abs() <= 8, "sphere at u = {u}: {g}, today {t}");
    }
}

/// Parity shade/kinds: today draws no isocurves and no seams on a sphere (so no wires at
/// all in Shaded), and outlines it by its silhouette in Wireframe.
#[cfg(feature = "exact")]
#[test]
fn a_sphere_has_no_isocurves_or_seam_and_a_wireframe_silhouette() {
    let gpu = Gpu::new(None, Gpu::instance()).expect("offscreen GPU");
    let mut s = Scene::new(
        Document {
            objects: vec![Object {
                id: [5; 16],
                color: [0, 0, 0, 255],
                geometry: Geometry::Solid(narwhal_host::exact::Source::Recipe(
                    r#"{"kind":"sphere","radius":5}"#.into(),
                )),
            }],
            ..Default::default()
        },
        640.0,
        480.0,
    );
    assert!(
        s.wires.owner.is_empty(),
        "sphere wires: {}",
        s.wires.owner.len()
    );
    let top = s.views.iter().position(|v| v.name == "Top").unwrap();
    s.views[top].mode = narwhal_host::render::Mode::Wireframe;
    s.views[top].grid.show_grid = false;
    s.views[top].grid.show_grid_axes = false;
    s.views[top].camera.zoom_extents([-5.0; 3], [5.0; 3]);
    let (w, h, px) = s.capture(&gpu, top).expect("capture");
    let lum = |x: u32, y: u32| {
        let i = ((y * w + x) * 4) as usize;
        px[i] as i32 + px[i + 1] as i32 + px[i + 2] as i32
    };
    let bg = lum(2, 2);
    // Ink along the horizontal through the centre: exactly the two silhouette crossings.
    let row = h / 2 + 3;
    let mut crossings = 0;
    let mut inside = false;
    for x in 0..w {
        let ink = lum(x, row) + 120 < bg;
        if ink && !inside {
            crossings += 1;
        }
        inside = ink;
    }
    assert_eq!(
        crossings, 2,
        "the silhouette circle, no seam or isocurve between"
    );
}

/// MEASURED today (parity gum/kinds 03, Perspective, 20 mm box on the origin): the three
/// visible faces are top 131, front 171 and side 92 (Blender Workbench, studio.sl).
#[cfg(feature = "exact")]
#[test]
fn a_box_in_perspective_has_todays_three_face_greys() {
    let gpu = Gpu::new(None, Gpu::instance()).expect("offscreen GPU");
    let mut s = Scene::new(
        Document {
            objects: vec![Object {
                id: [5; 16],
                color: [0, 0, 0, 255],
                geometry: Geometry::Solid(narwhal_host::exact::Source::Recipe(
                    r#"{"kind":"box","dx":20,"dy":20,"dz":20,"xform":[1,0,0,-10,0,1,0,-10,0,0,1,0,0,0,0,1]}"#.into(),
                )),
            }],
            ..Default::default()
        },
        640.0,
        480.0,
    );
    let p = s
        .views
        .iter()
        .position(|v| v.name == "Perspective")
        .unwrap();
    s.views[p].mode = narwhal_host::render::Mode::Shaded;
    s.views[p].grid.show_grid = false;
    s.views[p].grid.show_grid_axes = false;
    let (w, _h, px) = s.capture(&gpu, p).expect("capture");
    // Each visible face's centre (top, front -Y, side +X), sampled where it projects.
    let cam = s.views[p].camera;
    let grey = |q: [f64; 3]| {
        let (x, y) = narwhal_host::snap::project(&cam, q).expect("in front");
        let (x, y) = ((x - cam.x0) as u32, (y - cam.y0) as u32);
        px[((y * w + x) * 4) as usize] as i32
    };
    let faces = [
        grey([0.0, 0.0, 20.0]),
        grey([0.0, -10.0, 10.0]),
        grey([10.0, 0.0, 10.0]),
    ];
    eprintln!("perspective box top/front/side {faces:?}, today [131, 171, 92]");
    for (g, t) in faces.iter().zip([131, 171, 92]) {
        assert!((g - t).abs() <= 6, "face {g}, today {t}");
    }
}
