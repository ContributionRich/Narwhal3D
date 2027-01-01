// SPDX-License-Identifier: GPL-3.0-or-later
//! What the masks behind annotation text cover in the picture (TextMask, #1839).
use super::*;
use crate::app::tests::{app, typed};
use crate::app::App;
use crate::snap::project;

const MODES: [Mode; 8] = [
    Mode::Wireframe,
    Mode::Shaded,
    Mode::Monochrome,
    Mode::Ghosted,
    Mode::XRay,
    Mode::Technical,
    Mode::Pen,
    Mode::Artistic,
];
const RED: [u8; 3] = [200, 10, 30];

fn test_device() -> Option<Gpu> {
    Gpu::new(None, Gpu::instance())
        .map_err(|e| eprintln!("{e}: skipped"))
        .ok()
}

fn draw(dev: &Gpu, r: &Renderer, cam: &Camera, mode: Mode) -> Vec<u8> {
    let t = Offscreen::new(dev, cam.width as u32, cam.height as u32);
    r.draw_view(dev, cam, mode, &t.color_view, &t.depth_view, true);
    t.read(dev)
}

struct Picture {
    pixels: Vec<u8>,
    cam: Camera,
}

impl Picture {
    fn at(&self, x: usize, y: usize) -> [u8; 3] {
        let k = 4 * (y * self.cam.width as usize + x);
        [self.pixels[k], self.pixels[k + 1], self.pixels[k + 2]]
    }
    /// The pixels inside the world box `lo` to `hi` at height `z`, two pixels clear of it.
    fn inside(&self, lo: [f64; 2], hi: [f64; 2], z: f64) -> Vec<[u8; 3]> {
        let on = |x: f64, y: f64| {
            let (x, y) = project(&self.cam, [x, y, z]).unwrap();
            [x, y]
        };
        let c = [
            on(lo[0], lo[1]),
            on(hi[0], lo[1]),
            on(hi[0], hi[1]),
            on(lo[0], hi[1]),
        ];
        let turn = |a: [f64; 2], b: [f64; 2], p: [f64; 2]| {
            let (u, v) = ([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]);
            (u[0] * v[1] - u[1] * v[0]) / u[0].hypot(u[1])
        };
        let mut out = Vec::new();
        for y in 0..self.cam.height as usize {
            for x in 0..self.cam.width as usize {
                let p = [x as f64 + 0.5, y as f64 + 0.5];
                let off = [0, 1, 2, 3].map(|k| turn(c[k], c[(k + 1) % 4], p));
                if off.iter().all(|d| *d > 2.0) || off.iter().all(|d| *d < -2.0) {
                    out.push(self.at(x, y));
                }
            }
        }
        out
    }
}

fn far(a: [u8; 3], b: [u8; 3]) -> u8 {
    [0, 1, 2]
        .map(|k| a[k].abs_diff(b[k]))
        .into_iter()
        .max()
        .unwrap()
}

/// How many of `pixels` are not `color` (the paper of a line mode has grain).
fn others(pixels: &[[u8; 3]], color: [u8; 3]) -> usize {
    assert!(pixels.len() > 40, "{} pixels", pixels.len());
    pixels.iter().filter(|p| far(**p, color) > 14).count()
}

fn paper(mode: Mode) -> [u8; 3] {
    let [r, g, b, _] = pane_background(mode).map(|v| (v * 255.0).round() as u8);
    [r, g, b]
}

fn picture(a: &App, mode: Mode, cam: Camera) -> Option<Picture> {
    let dev = test_device()?;
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    r.mode = mode;
    a.scene.upload(&dev, &mut r);
    let cam = Camera {
        x0: 0.0,
        y0: 0.0,
        ..cam
    };
    let pixels = draw(&dev, &r, &cam, mode);
    Some(Picture { pixels, cam })
}

/// The text "AB" of height 3 from (0, 0) to (4.5, 3) with a line through it at height `z`,
/// and the cameras: from above, and slanted.
fn line_through_a_text(z: f64) -> (App, [Camera; 2]) {
    let mut a = app();
    typed(&mut a, "Text\nHeight=3\n0,3,0\nAB\n");
    typed(&mut a, &format!("Line\n-6,1.5,{z}\n10,1.5,{z}\n"));
    a.scene.selected = vec![0];
    let slanted = *a.scene.camera();
    let mut above = slanted;
    assert!(above.set_named("Top"));
    let fit = |mut c: Camera| {
        c.zoom_extents([-6.0, -3.0, 0.0], [10.0, 6.0, 1.0]);
        c
    };
    (a, [fit(above), fit(slanted)])
}

/// The strip of the margin left of the text, which the line crosses.
const STRIP: [[f64; 2]; 2] = [[-1.0, -1.0], [0.0, 4.0]];

/// In every mode that draws annotation text, a mask covers the grid and the line in its
/// plane with the pane's background or its colour, and the text stays on it.
#[test]
fn a_mask_covers_what_lies_in_its_plane_but_not_the_text() {
    let (mut a, cams) = line_through_a_text(0.0);
    let bare: Vec<_> = (cams.iter())
        .map(|c| picture(&a, Mode::Shaded, *c))
        .collect();
    if bare.iter().any(Option::is_none) {
        return;
    }
    for p in bare.iter().flatten() {
        let line = others(&p.inside(STRIP[0], STRIP[1], 0.0), paper(Mode::Shaded));
        assert!(line > 10, "the line is seen without a mask: {line}");
    }
    for (command, color) in [
        ("TextMask Background Margin=1\n", None),
        ("TextMask Solid Color=200,10,30 Margin=1\n", Some(RED)),
    ] {
        a.scene.selected = vec![0];
        typed(&mut a, command);
        a.scene.selected.clear();
        for mode in MODES {
            for (k, cam) in cams.iter().enumerate() {
                let p = picture(&a, mode, *cam).unwrap();
                let color = color.unwrap_or(paper(mode));
                let strip = others(&p.inside(STRIP[0], STRIP[1], 0.0), color);
                assert_eq!(strip, 0, "{mode:?} {k}: covered");
                let text = others(&p.inside([0.0, 0.0], [4.5, 3.0], 0.0), color);
                assert!(text > 30, "{mode:?} {k}: the text is on it: {text}");
                let beyond = p.inside([-3.0, 1.0], [-1.0, 2.0], 0.0);
                assert!(others(&beyond, color) > 5, "{mode:?} {k}: the line goes on");
            }
        }
        // Rendered draws no annotation text, so no mask.
        let p = picture(&a, Mode::Rendered, cams[0]).unwrap();
        let line = p.inside(STRIP[0], STRIP[1], 0.0);
        assert!(others(&line, color.unwrap_or(paper(Mode::Rendered))) > 5);
    }
}

/// A line behind the mask is covered; one in front of it, or in its plane and brought to
/// the front, is not.
#[test]
fn a_mask_covers_nothing_in_front_of_it() {
    for (z, order, seen) in [
        (-1.0, "", false),
        (1.0, "", true),
        (0.0, "BringToFront\n", true),
        (0.0, "SendToBack\n", false),
    ] {
        let (mut a, cams) = line_through_a_text(z);
        typed(&mut a, "TextMask Solid Color=200,10,30 Margin=1\n");
        a.scene.selected = vec![1];
        typed(&mut a, order);
        a.scene.selected.clear();
        for mode in [Mode::Wireframe, Mode::Shaded, Mode::Technical] {
            for (k, cam) in cams.iter().enumerate() {
                let Some(p) = picture(&a, mode, *cam) else {
                    return;
                };
                let line = others(&p.inside(STRIP[0], STRIP[1], 0.0), RED);
                assert_eq!(line > 10, seen, "{mode:?} {k} z {z} {order}: {line}");
            }
        }
    }
}

/// Of two masked texts, the nearer covers the farther whatever was made first; in one
/// plane the later one, or the one brought to the front.
#[test]
fn masks_cover_each_other_by_distance_then_by_draw_order() {
    for (heights, front, red) in [
        ([0.0, 1.0], None, false),
        ([1.0, 0.0], None, true),
        ([0.0, 0.0], None, false),
        ([0.0, 0.0], Some(0), true),
    ] {
        let mut a = app();
        for (z, color) in heights.into_iter().zip(["200,10,30", "10,30,200"]) {
            typed(&mut a, &format!("Text\nHeight=3\n0,3,{z}\nAB\n"));
            a.scene.selected = vec![a.scene.doc.objects.len() as u32 - 1];
            typed(&mut a, &format!("TextMask Solid Color={color} Margin=1\n"));
        }
        if let Some(k) = front {
            a.scene.selected = vec![k];
            typed(&mut a, "BringToFront\n");
        }
        a.scene.selected.clear();
        let mut cam = *a.scene.camera();
        assert!(cam.set_named("Top"));
        cam.zoom_extents([-6.0, -3.0, 0.0], [10.0, 6.0, 1.0]);
        let Some(p) = picture(&a, Mode::Shaded, cam) else {
            return;
        };
        let want = if red { RED } else { [10, 30, 200] };
        let strip = p.inside(STRIP[0], STRIP[1], 0.0);
        assert_eq!(others(&strip, want), 0, "{heights:?} {front:?}");
    }
}

/// The mask of a text in a block shows with each instance, and a hidden selection's not.
#[test]
fn masks_of_block_members_and_of_hidden_objects() {
    let (mut a, cams) = line_through_a_text(0.0);
    typed(&mut a, "TextMask Solid Color=200,10,30 Margin=1\n");
    let k = (a.scene.doc.objects.iter())
        .position(|o| matches!(o.geometry, crate::document::Geometry::Annotation { .. }))
        .unwrap();
    let member = a.scene.doc.objects[k].geometry.clone();
    let instance = crate::document::Geometry::Instance(vec![(member, [0; 4])]);
    a.scene.doc.objects[k].geometry = instance;
    a.scene.selected.clear();
    let Some(p) = picture(&a, Mode::Shaded, cams[0]) else {
        return;
    };
    let strip = |p: &Picture| p.inside(STRIP[0], STRIP[1], 0.0);
    assert_eq!(others(&strip(&p), RED), 0, "in the instance");
    a.scene.drag_hidden = vec![k as u32];
    let p = picture(&a, Mode::Shaded, cams[0]).unwrap();
    assert!(strip(&p).iter().all(|c| far(*c, RED) > 14), "hidden");
}

/// A Gumball drag that moves the drawn selection moves its mask with it.
#[test]
fn a_mask_moves_with_a_drawn_drag() {
    let Some(dev) = test_device() else { return };
    let (mut a, cams) = line_through_a_text(0.0);
    typed(&mut a, "TextMask Solid Color=200,10,30 Margin=1\n");
    a.scene.selected = vec![0];
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut r);
    let mut by = unit();
    by[7] = -8.0;
    r.set_moving(Some(by));
    let cam = Camera {
        x0: 0.0,
        y0: 0.0,
        ..cams[0]
    };
    let pixels = draw(&dev, &r, &cam, Mode::Shaded);
    let p = Picture { pixels, cam };
    let was = p.inside(STRIP[0], STRIP[1], 0.0);
    assert!(was.iter().all(|c| far(*c, RED) > 14), "not where it was");
    let now = p.inside([-1.0, -5.0], [0.0, -4.0], 0.0);
    assert_eq!(others(&now, RED), 0, "where it is dragged");
}

fn unit() -> [f64; 16] {
    let mut m = [0.0; 16];
    [0, 5, 10, 15].into_iter().for_each(|k| m[k] = 1.0);
    m
}

/// A clipping plane of the view clips a mask and its text as it clips everything else.
#[test]
fn a_clipping_plane_clips_the_mask() {
    let Some(dev) = test_device() else { return };
    let (mut a, cams) = line_through_a_text(0.0);
    typed(&mut a, "TextMask Solid Color=200,10,30 Margin=1\n");
    a.scene.selected.clear();
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut r);
    // Left of x 2.25, the middle of the text, is clipped.
    r.set_view_extras(&[[-1.0, 0.0, 0.0, 2.25]], !0, &[]);
    let cam = Camera {
        x0: 0.0,
        y0: 0.0,
        ..cams[0]
    };
    let pixels = draw(&dev, &r, &cam, Mode::Shaded);
    let p = Picture { pixels, cam };
    let red = |lo, hi| {
        let box_ = p.inside(lo, hi, 0.0);
        (
            box_.iter().filter(|c| far(**c, RED) <= 2).count(),
            box_.len(),
        )
    };
    assert_eq!(red([-1.0, -1.0], [2.2, 4.0]).0, 0, "clipped");
    let (kept, all) = red([4.6, -1.0], [5.5, 4.0]);
    assert!(all > 50 && kept == all, "the rest stays: {kept} of {all}");
}

/// Captured with a transparent background (drawn over black and over white), a background
/// mask is transparent too, and still hides the line behind the text.
#[test]
fn a_background_mask_is_transparent_in_a_transparent_capture() {
    let Some(dev) = test_device() else { return };
    let (mut a, cams) = line_through_a_text(0.0);
    typed(&mut a, "TextMask Background Margin=1\n");
    a.scene.selected.clear();
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut r);
    let cam = Camera {
        x0: 0.0,
        y0: 0.0,
        ..cams[0]
    };
    for (grey, level) in [(0.0, 0), (1.0, 255)] {
        r.backdrop.set(Some(grey));
        for mode in [Mode::Shaded, Mode::Technical] {
            let pixels = draw(&dev, &r, &cam, mode);
            let p = Picture { pixels, cam };
            let strip = p.inside(STRIP[0], STRIP[1], 0.0);
            assert_eq!(others(&strip, [level; 3]), 0, "{mode:?} over {grey}");
        }
    }
}

/// The text drawn on its mask has the line width of the annotation's own lines.
#[test]
fn the_text_on_a_mask_keeps_its_print_width() {
    let (mut a, cams) = line_through_a_text(0.0);
    typed(&mut a, "TextMask Solid Color=200,10,30 Margin=1\n");
    a.scene.selected.clear();
    let mut text = |half_width_px: f32| {
        let style = crate::linetype::OwnerStyle {
            pattern: 0,
            half_width_px,
            print_color: None,
        };
        a.scene.wire_styles = std::sync::Arc::new(WireStyles {
            per_object: vec![style; 2],
            patterns: Vec::new(),
        });
        let p = picture(&a, Mode::Shaded, cams[0])?;
        Some(others(&p.inside([0.0, 0.0], [4.5, 3.0], 0.0), RED))
    };
    let (Some(thin), Some(wide)) = (text(0.0), text(3.0)) else {
        return;
    };
    assert!(wide > 2 * thin, "{thin} and {wide} pixels");
}
