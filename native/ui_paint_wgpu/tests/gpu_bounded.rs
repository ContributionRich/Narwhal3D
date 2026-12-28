//! GPU memory stays bounded while the drawn text keeps changing (tooltips and flyouts
//! over many buttons). MEASURED 2026-12-22: the native host panicked with
//! `wgpu error: Out of Memory` after the left-toolbar hover sweep and flyout hold; the
//! glyph atlas was never trimmed, so every glyph ever drawn stayed "in use" and the
//! atlas could only grow (up to the adapter's texture limit).

use narwhal_ui_paint_wgpu::{FontSet, OffscreenGpu, PaintList, PaintOp};

fn allocated(gpu: &OffscreenGpu) -> Option<u64> {
    gpu.device
        .generate_allocator_report()
        .map(|r| r.total_allocated_bytes)
}

/// One frame: a "tooltip" of distinct glyphs (sizes and subpixel origins vary per frame,
/// as hover positions do), the way successive tooltips and flyout labels differ.
fn frame(k: usize) -> PaintList {
    let mut ops = Vec::new();
    for j in 0..12 {
        let n = (k * 12 + j) as u32;
        let text: String = (0..24)
            .map(|i| char::from_u32(0x21 + (n * 7 + i * 13) % 0x5d).unwrap())
            .collect();
        ops.push(PaintOp::Text {
            font: 0,
            x: 4.0 + (n % 4) as f32 * 0.25,
            y: 10.0 + j as f32 * 20.0,
            size: 10.0 + (n % 97) as f32 * 2.0,
            color: [1.0; 4],
            text,
            rounded: false,
        });
    }
    PaintList {
        width: 320,
        height: 256,
        scale: 1.0,
        ops,
    }
}

#[test]
fn glyph_atlas_memory_is_bounded_across_changing_text() {
    let gpu = OffscreenGpu::new().expect("offscreen adapter");
    let mut painter = gpu.painter(FontSet::bundled().expect("fonts"));
    let Some(_) = allocated(&gpu) else {
        eprintln!("adapter has no allocator report: skipped");
        return;
    };
    for k in 0..40 {
        gpu.render(&mut painter, &frame(k), [0.0, 0.0, 0.0, 1.0])
            .expect("paint");
    }
    let warm = allocated(&gpu).unwrap();
    for k in 40..400 {
        gpu.render(&mut painter, &frame(k), [0.0, 0.0, 0.0, 1.0])
            .expect("paint");
    }
    let after = allocated(&gpu).unwrap();
    eprintln!("allocated: warm {warm} after {after}");
    // One frame's glyphs fit a small atlas: steady state must not grow without bound.
    assert!(
        after <= warm + 16 * 1024 * 1024,
        "GPU memory grew from {warm} to {after} bytes over 360 frames"
    );
}

/// One frame of `n` rectangles (a Gumball drag repaints thousands of vertices a frame).
fn rects(n: usize) -> PaintList {
    let ops = (0..n)
        .map(|i| {
            let x = (i % 64) as f32 * 5.0;
            let y = (i / 64 % 48) as f32 * 5.0;
            PaintOp::Rect {
                rect: [x, y, x + 4.0, y + 4.0],
                color: [1.0, 0.5, 0.0, 1.0],
            }
        })
        .collect();
    PaintList {
        width: 320,
        height: 256,
        scale: 1.0,
        ops,
    }
}

#[test]
fn paints_reuse_one_vertex_buffer() {
    let dev = OffscreenGpu::new().expect("offscreen adapter");
    let mut painter = dev.painter(FontSet::bundled().expect("fonts"));
    for k in 0..60 {
        let (image, _) = dev
            .render(&mut painter, &rects(2000 + (k * 37) % 900), [0.0; 4])
            .expect("paint");
        // Still drawn from the rewritten buffer: the first rectangle (y up) is orange.
        let p = &image.at(1, 256 - 2)[..3];
        assert!(
            p[0] == 255 && p[1] > 0 && p[1] < 255 && p[2] == 0,
            "frame {k}: {p:?}"
        );
    }
    // Made once, grown at most once or twice; a buffer a paint is a new 5 MB a frame.
    assert!(
        painter.vertex_buffers_made() <= 2,
        "{} vertex buffers for 60 paints",
        painter.vertex_buffers_made()
    );
}

/// The same tooltips beside a label that stays as it is (kept paint to paint, so the
/// paints that keep it do not trim the glyph atlas): still no error and no unbounded
/// growth, the atlas filling up makes a paint lay everything out after a trim.
#[test]
fn glyph_atlas_stays_bounded_beside_kept_text() {
    let dev = OffscreenGpu::new().expect("offscreen adapter");
    let mut painter = dev.painter(FontSet::bundled().expect("fonts"));
    let with_label = |k: usize| {
        let mut list = frame(k);
        list.ops.push(PaintOp::Rect {
            rect: [0.0, 240.0, 320.0, 256.0],
            color: [0.2, 0.2, 0.2, 1.0],
        });
        list.ops.push(PaintOp::Text {
            font: 0,
            x: 4.0,
            y: 242.0,
            size: 11.0,
            color: [1.0; 4],
            text: "Perspective".to_owned(),
            rounded: true,
        });
        list
    };
    let mut kept = 0;
    for k in 0..40 {
        let (_, st) = dev
            .render(&mut painter, &with_label(k), [0.0, 0.0, 0.0, 1.0])
            .expect("paint");
        kept += (st.text_prepared < st.text_segments) as usize;
    }
    assert!(kept > 0, "fixture: the label is kept");
    let Some(warm) = allocated(&dev) else {
        eprintln!("adapter has no allocator report: skipped");
        return;
    };
    for k in 40..400 {
        dev.render(&mut painter, &with_label(k), [0.0, 0.0, 0.0, 1.0])
            .expect("paint");
    }
    let after = allocated(&dev).unwrap();
    assert!(
        after <= warm + 16 * 1024 * 1024,
        "GPU memory grew from {warm} to {after} bytes over 360 frames"
    );
}
