// SPDX-License-Identifier: GPL-3.0-or-later
//! The line shader draws linetypes and print widths ([`crate::linetype`]).
use super::*;
use crate::document::{self, Document, Geometry, NurbsCurve};
use crate::linetype::{OwnerStyle, WireStyles};
use crate::Scene;

const W: u32 = 200;
const H: u32 = 200;

/// The Top view of a black line along x from -10 to 10 (20 world units over 200 px),
/// drawn with `style`: the pixels of the row it lies on, and of the whole picture.
fn picture(style: Option<OwnerStyle>, patterns: Vec<Vec<f32>>) -> Option<(Vec<u8>, f64)> {
    picture_at(style, patterns, [0.0, 0.0], 1.0)
}

/// [`picture`] with the view panned by `pan` (world units) and zoomed by `zoom`.
fn picture_at(
    style: Option<OwnerStyle>,
    patterns: Vec<Vec<f32>>,
    pan: [f64; 2],
    zoom: f64,
) -> Option<(Vec<u8>, f64)> {
    let gfx = Gpu::new(None, Gpu::instance())
        .map_err(|e| eprintln!("{e}: skipped"))
        .ok()?;
    let line = document::Object {
        id: [7; 16],
        color: [0, 0, 0, 255],
        geometry: Geometry::Curve(NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![-10.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0],
            rational: false,
        }),
    };
    let doc = Document {
        objects: vec![line],
        locked: Default::default(),
        ..Default::default()
    };
    let mut scene = Scene::new(doc, W as f64, H as f64);
    scene.active = 0; // Top
    scene.maximize(true);
    scene.views[0].mode = Mode::Wireframe;
    scene.views[0]
        .camera
        .zoom_extents([-10.0, -10.0, 0.0], [10.0, 10.0, 0.0]);
    let cam = &mut scene.views[0].camera;
    cam.target[0] += pan[0];
    cam.target[1] += pan[1];
    cam.distance /= zoom;
    let ppu = scene.views[0].camera.pixels_per_unit();
    if let Some(s) = style {
        scene.wire_styles = std::sync::Arc::new(WireStyles {
            per_object: vec![s],
            patterns,
        });
    }
    let mut r = Renderer::new(&gfx, viewport_format(&gfx));
    scene.upload(&gfx, &mut r);
    let t = Offscreen::new(&gfx, W, H);
    scene.draw(&gfx, &r, &t.color_view, &t.depth_view);
    Some((t.read(&gfx), ppu))
}

fn dark(px: &[u8], x: u32, y: u32) -> bool {
    let i = ((y * W + x) * 4) as usize;
    let bg = background().map(|v| v * 255.0);
    (0..3).all(|c| (px[i + c] as f64) < bg[c] - 40.0)
}

/// The line's row (the darkest row at the middle column).
fn line_row(px: &[u8]) -> u32 {
    (0..H)
        .min_by_key(|&y| {
            let i = ((y * W + W / 2) * 4) as usize;
            px[i] as u32 + px[i + 1] as u32 + px[i + 2] as u32
        })
        .unwrap()
}

#[test]
fn a_dashed_line_has_gaps_where_its_pattern_puts_them() {
    // Panned and zoomed the dashes stay 10 px, counted from the line's start.
    for (pan, zoom) in [([0.0, 0.0], 1.0), ([1.37, 0.4], 1.0), ([0.0, 0.0], 1.3)] {
        dashes_in(pan, zoom);
    }
}

fn dashes_in(pan: [f64; 2], zoom: f64) {
    let Some((solid, _)) = picture_at(None, vec![], pan, zoom) else {
        return;
    };
    let row = line_row(&solid);
    let span: Vec<u32> = (0..W).filter(|&x| dark(&solid, x, row)).collect();
    assert!(
        span.len() > 90,
        "the solid line covers the view: {}",
        span.len()
    );
    // 10 px dashes, 10 px gaps, from the line's start (its left end).
    let dashed = OwnerStyle {
        pattern: 1,
        half_width_px: 0.0,
        ..Default::default()
    };
    let Some((px, ppu)) = picture_at(Some(dashed), vec![vec![10.0, 10.0]], pan, zoom) else {
        return;
    };
    let start = span[0] as f64;
    // The line's start is in view (it starts the dark span), not cut off at the edge.
    assert!(span[0] > 0, "{pan:?} {zoom}");
    let _ = ppu;
    let (mut on, mut off) = (0, 0);
    for x in span[0]..=span[span.len() - 1] {
        let s = x as f64 + 0.5 - start;
        let phase = s.rem_euclid(20.0);
        // Away from each dash end (anti-aliased, half a pixel of slack).
        if (2.0..8.0).contains(&phase) {
            assert!(dark(&px, x, row), "x {x} (s {s}) is on a dash");
            on += 1;
        } else if (12.0..18.0).contains(&phase) {
            assert!(!dark(&px, x, row), "x {x} (s {s}) is in a gap");
            off += 1;
        }
    }
    assert!(on > 20 && off > 20, "{on} dash, {off} gap pixels checked");
}

#[test]
fn a_print_width_draws_wider() {
    let Some((solid, _)) = picture(None, vec![]) else {
        return;
    };
    let thick = OwnerStyle {
        pattern: 0,
        half_width_px: 4.0,
        ..Default::default()
    };
    let Some((wide, _)) = picture(Some(thick), vec![]) else {
        return;
    };
    let height = |px: &[u8]| (0..H).filter(|&y| dark(px, W / 2, y)).count();
    let (a, b) = (height(&solid), height(&wide));
    assert!(a <= 2 && b >= 7, "normal {a} px, 8 px print width {b} px");
}
