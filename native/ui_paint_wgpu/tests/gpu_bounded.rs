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
