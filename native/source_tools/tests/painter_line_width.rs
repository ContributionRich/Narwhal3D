//! Bug #161: control points and the dashed control polygon drew too thick on HiDPI.
//!
//! Blender's line-width API is asymmetric (MEASURED, `source/blender/gpu/intern/
//! gpu_state.cc`): `GPU_line_width(w)` stores `max(1, w * U.pixelsize)` (PHYSICAL), and
//! `GPU_line_width_get()` returns that stored physical value. So saving with get() and
//! restoring with GPU_line_width() multiplies by the pixel size on every round trip.
//! The native painter did exactly that around each draw list, and a draw list starts
//! without setting a width (the recorder assumes 1.0 and records only changes), so at
//! pixel size 2 each inline paint left the width doubled: control-point outlines and
//! dashes came out 4, 8... physical pixels instead of 2.
//!
//! This suite reads the painter's `PainterGPUState` and simulates paints with the
//! expressions it actually uses, against a model of Blender's two calls.

use std::{fs, path::Path};

fn painter() -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::read_to_string(root.join("blender_patches/native_painter/wm_narwhal_painter.cc")).unwrap()
}

/// The text between `start` and the first `end` after it.
fn between<'a>(s: &'a str, start: &str, end: &str) -> &'a str {
    let a = s
        .find(start)
        .unwrap_or_else(|| panic!("{start} not in the painter"))
        + start.len();
    let b = s[a..]
        .find(end)
        .unwrap_or_else(|| panic!("{end} after {start}"))
        + a;
    &s[a..b]
}

/// Blender's `GPU_line_width` (gpu_state.cc): logical -> stored physical.
fn gpu_line_width(logical: f32, pixelsize: f32) -> f32 {
    (logical * pixelsize).max(1.0)
}

/// The width the painter restores on exit, by the expression it uses.
fn restore_arg(expr: &str, saved_physical: f32, pixelsize: f32) -> f32 {
    match expr {
        "line_width_" => saved_physical,
        "painter_logical_line_width(line_width_, U.pixelsize)" => {
            if pixelsize > 0.0 {
                saved_physical / pixelsize
            } else {
                saved_physical
            }
        }
        other => panic!("unmodelled restore expression: {other}"),
    }
}

/// Physical width of a list's unscaled lines (marker outlines, dashes) on each of
/// `paints` consecutive inline paints, starting from the host's own `line_width_set(1.0)`.
fn paint_widths(pixelsize: f32, paints: usize) -> Vec<f32> {
    let src = painter();
    let class = between(&src, "class PainterGPUState {", "\n};");
    let ctor = between(class, "PainterGPUState(", "~PainterGPUState()");
    let dtor = between(class, "~PainterGPUState()", "\n  }");
    let resets = ctor.contains("GPU_line_width(1.0f);");
    let restore = between(dtor, "\n    GPU_line_width(", ");\n")
        .trim()
        .to_string();
    let mut state = gpu_line_width(1.0, pixelsize);
    let mut out = Vec::new();
    for _ in 0..paints {
        let saved = state; // float line_width_ = GPU_line_width_get();
        if resets {
            state = gpu_line_width(1.0, pixelsize);
        }
        out.push(state); // the list's LINES draw at the current width
        state = gpu_line_width(restore_arg(&restore, saved, pixelsize), pixelsize);
    }
    assert_eq!(
        state,
        gpu_line_width(1.0, pixelsize),
        "painter must leave the host's width as it found it"
    );
    out
}

#[test]
fn scale_two_lines_are_twice_scale_one_not_more() {
    let one = paint_widths(1.0, 4);
    let two = paint_widths(2.0, 4);
    assert_eq!(one, vec![1.0; 4], "pixel size 1");
    assert_eq!(
        two,
        vec![2.0; 4],
        "pixel size 2 must be exactly 2x pixel size 1"
    );
}

#[test]
fn a_list_starts_at_the_recorders_width() {
    let src = painter();
    let ctor = between(&src, "PainterGPUState(", "~PainterGPUState()");
    assert!(
        ctor.contains("GPU_line_width(1.0f);"),
        "ctor must reset to the recorder's 1.0"
    );
}
