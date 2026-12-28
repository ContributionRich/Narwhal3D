//! A paint that repeats most of the previous paint (an orbit repaints the same chrome
//! every frame; only the view cube and a readout change) lays out only the text that
//! changed and writes only the vertex bytes that changed, and its pixels are exactly
//! those a fresh painter gives for the same list (no tolerance).

use narwhal_ui_paint_wgpu::{FontSet, OffscreenGpu, PaintList, PaintOp};

const W: u32 = 320;
const H: u32 = 240;

/// One frame: chrome rows (a rectangle under a label each, so every label is its own
/// text segment), a "view cube" whose triangles turn with `turn`, and a readout whose
/// text is `readout`. `rows` labels; `cube_first` puts the cube before the chrome.
fn frame(turn: usize, readout: &str, rows: usize, cube_first: bool) -> PaintList {
    let mut chrome = Vec::new();
    for r in 0..rows {
        let y = 8.0 + r as f32 * 18.0;
        chrome.push(PaintOp::Rect {
            rect: [4.0, y - 4.0, 120.0, y + 12.0],
            color: [0.2, 0.25 + r as f32 * 0.05, 0.3, 1.0],
        });
        chrome.push(PaintOp::Text {
            font: 0,
            x: 8.0,
            y,
            size: 12.0,
            color: [1.0; 4],
            text: format!("Layer {r}"),
            rounded: true,
        });
    }
    let a = turn as f32 * 0.21;
    let (c, s) = (a.cos(), a.sin());
    let p = |x: f32, y: f32| {
        [
            220.0 + 40.0 * (c * x - s * y),
            150.0 + 40.0 * (s * x + c * y),
        ]
    };
    let mut xy = Vec::new();
    for (q, r) in [((-1.0, -1.0), (1.0, -1.0)), ((1.0, -1.0), (1.0, 1.0))] {
        for v in [p(0.0, 0.0), p(q.0, q.1), p(r.0, r.1)] {
            xy.extend(v);
        }
    }
    let cube = vec![
        PaintOp::Tris {
            xy,
            color: [0.9, 0.4, 0.1, 1.0],
        },
        PaintOp::Lines {
            xy: [p(-1.0, 1.0), p(1.0, 1.0)].concat(),
            color: [0.0, 0.0, 0.0, 1.0],
        },
    ];
    let readout = vec![
        PaintOp::Rect {
            rect: [140.0, 4.0, 316.0, 20.0],
            color: [0.1, 0.1, 0.1, 1.0],
        },
        PaintOp::Text {
            font: 0,
            x: 144.0,
            y: 8.0,
            size: 11.0,
            color: [0.9, 0.9, 0.2, 1.0],
            text: readout.to_owned(),
            rounded: false,
        },
    ];
    let ops = if cube_first {
        [cube, chrome, readout].concat()
    } else {
        [chrome, readout, cube].concat()
    };
    PaintList {
        width: W,
        height: H,
        scale: 1.0,
        ops,
    }
}

#[test]
fn a_repeated_paint_redoes_only_what_changed_and_looks_the_same() {
    let dev = OffscreenGpu::new().expect("offscreen adapter");
    let fonts = || FontSet::bundled().expect("fonts");
    let mut kept = dev.painter(fonts());
    let clear = [0.05, 0.05, 0.05, 1.0];
    // (turn, readout, rows, cube first): orbit frames (the cube turns, the readout
    // changes or not), an identical frame, a row more and a row less (text segments and
    // vertices grow and shrink), and the cube ahead of the chrome (as the host composes).
    let frames = [
        (0, "x 1.00 y 2.00", 8, false),
        (1, "x 1.00 y 2.00", 8, false),
        (2, "x 1.25 y 2.00", 8, false),
        (2, "x 1.25 y 2.00", 8, false),
        (3, "x 1.50 y 2.10", 9, false),
        (4, "x 1.50 y 2.10", 7, false),
        (5, "x 1.50 y 2.10", 7, true),
        (6, "x 1.75 y 2.10", 7, true),
        (6, "x 1.75 y 2.10", 7, true),
    ];
    let mut seen = Vec::new();
    for (k, &(turn, readout, rows, first)) in frames.iter().enumerate() {
        let list = frame(turn, readout, rows, first);
        let (got, st) = dev.render(&mut kept, &list, clear).expect("paint");
        let mut fresh = dev.painter(fonts());
        let (want, full) = dev.render(&mut fresh, &list, clear).expect("paint");
        let differ = got
            .pixels
            .iter()
            .zip(&want.pixels)
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(differ, 0, "frame {k}: bytes differ from a fresh painter");
        assert_eq!(full.text_prepared, full.text_segments, "a fresh painter");
        assert!(
            full.vertex_bytes_written > 0,
            "a fresh painter writes them all"
        );
        assert!(full.text_segments > rows, "fixture: a segment a label");
        seen.push((
            st.text_prepared,
            st.vertex_bytes_written,
            full.vertex_bytes_written,
        ));
    }
    eprintln!("(text segments laid out, vertex bytes written, of) per frame: {seen:?}");
    // The cube turned, the text did not: no text laid out, the cube's bytes only.
    assert_eq!(seen[1].0, 0, "frame 1 laid text out again");
    assert!(
        seen[1].1 > 0 && seen[1].1 * 4 < seen[1].2,
        "frame 1: {:?}",
        seen[1]
    );
    // The readout changed: its one segment.
    assert_eq!(seen[2].0, 1, "frame 2: only the readout");
    // The same frame again: nothing at all.
    assert_eq!((seen[3].0, seen[3].1), (0, 0), "frame 3 repeated frame 2");
    assert_eq!((seen[8].0, seen[8].1), (0, 0), "frame 8 repeated frame 7");
    // The cube ahead of the chrome: still only the cube's bytes.
    assert!(seen[7].1 * 4 < seen[7].2, "frame 7: {:?}", seen[7]);
}

/// Every `PARTIAL` paints that keep text segments, one lays everything out again (and
/// trims the glyph atlas), so the glyphs held between trims stay bounded.
#[test]
fn kept_text_is_laid_out_again_now_and_then() {
    const PARTIAL: usize = 64;
    let dev = OffscreenGpu::new().expect("offscreen adapter");
    let mut painter = dev.painter(FontSet::bundled().expect("fonts"));
    let mut full = Vec::new();
    for k in 0..PARTIAL * 2 + 4 {
        let list = frame(k, &format!("x {k}"), 6, false);
        let (_, st) = dev.render(&mut painter, &list, [0.0; 4]).expect("paint");
        if st.text_prepared == st.text_segments {
            full.push(k);
        }
    }
    assert_eq!(full, [0, PARTIAL + 1, 2 * PARTIAL + 2], "whole layouts");
}

#[test]
fn measured_widths_are_shaped_once() {
    let dev = OffscreenGpu::new().expect("offscreen adapter");
    let mut painter = dev.painter(FontSet::bundled().expect("fonts"));
    let a = painter.measure(0, 12.0, "Perspective").unwrap();
    let shaped = painter.shapes();
    for _ in 0..10 {
        assert_eq!(painter.measure(0, 12.0, "Perspective").unwrap(), a);
    }
    assert_eq!(
        painter.shapes(),
        shaped,
        "a measured width was shaped again"
    );
    // Another size or text is its own width.
    let b = painter.measure(0, 24.0, "Perspective").unwrap();
    assert!(b > a * 1.5, "{a} {b}");
    assert_eq!(painter.shapes(), shaped + 1);
    // New shaping rules (metrics hinting: one of the two calls changes it) measure
    // again, the same as a fresh painter.
    painter.set_metrics_hinting(false);
    painter.set_metrics_hinting(true);
    let hinted = painter.measure(0, 12.0, "Perspective").unwrap();
    assert_eq!(painter.shapes(), shaped + 2);
    let mut fresh = dev.painter(FontSet::bundled().expect("fonts"));
    fresh.set_metrics_hinting(true);
    assert_eq!(fresh.measure(0, 12.0, "Perspective").unwrap(), hinted);
}

/// Fonts handed out for change ([`Painter::fonts_mut`]) may shape differently: a width
/// measured before is shaped again after.
#[test]
fn changed_fonts_measure_again() {
    let dev = OffscreenGpu::new().expect("offscreen adapter");
    let mut painter = dev.painter(FontSet::bundled().expect("fonts"));
    let a = painter.measure(0, 12.0, "Top").unwrap();
    let shaped = painter.shapes();
    let _ = painter.fonts_mut();
    assert_eq!(painter.measure(0, 12.0, "Top").unwrap(), a);
    assert_eq!(painter.shapes(), shaped + 1, "a kept width after fonts_mut");
}
