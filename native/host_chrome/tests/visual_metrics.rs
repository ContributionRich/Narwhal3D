//! Pinned chrome metrics and the left tool grid's wheel scroll, against today's app.
//! MEASURED values come from narwhal3d (design.py, ui.py, toolbars.py) and a scale-1.3
//! capture of today's app (2560 x 1348, artifacts/ui.png).

use narwhal_host_chrome::metrics as m;
use narwhal_host_chrome::*;
use narwhal_ui_core::draw_list::DrawList;
use narwhal_ui_paint_wgpu::{decode_v4, PaintOp};
use std::collections::BTreeSet;

fn measure(text: &str, px: f64) -> f64 {
    text.chars().count() as f64 * px * 0.5
}

fn registry() -> BTreeSet<String> {
    ["new", "open", "save", "line", "circle"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

fn lay(c: &mut Chrome, s: &ChromeState, w: u32, h: u32) -> Vec<PaintOp> {
    let mut l = DrawList::new(w, h, 1).unwrap();
    c.layout(w, h, s, &mut measure, &mut l).unwrap();
    decode_v4(&l.finish().unwrap()).unwrap().ops
}

#[test]
fn metrics_match_today() {
    assert_eq!(m::MENU_FONT, 11.0);
    assert_eq!(m::MENU_TITLE_PAD_X, 7.5);
    assert_eq!(m::PROMPT_FONT, 13.0);
    assert_eq!(m::CONSOLE_INPUT_FONT, 14.0);
    assert_eq!(m::CONSOLE_LINE_H, 16.0);
    assert_eq!(m::RADIUS, 6.0);
    assert_eq!(m::COORDINATE_SLOT_W, 242.0);
    assert_eq!(m::TOOL_WHEEL_STEP, 114.0);
    assert_eq!(m::TITLE_CHIP_INSET, 6.0);
    assert_eq!(m::TITLE_CHIP_PAD_X, 10.0);
    assert_eq!(m::TITLE_CHIP_PAD_Y, 6.0);
    assert_eq!(m::VIEWPORT_BORDER_W, 2.0);
    // Blender's widget unit: 20 px at 1.0, MEASURED 25 px at 1.3, 40 px at 2.0.
    assert_eq!(m::blender_unit(1.0), 20.0);
    assert_eq!(m::blender_unit(1.3), 25.0);
    assert_eq!(m::blender_unit(2.0), 40.0);
    assert_eq!(m::blender_unit(0.65), 14.0);
}

#[test]
fn category_strip_has_separators_and_rounded_active_chip() {
    let mut c = Chrome::new(&registry()).unwrap();
    // The standard layout (the default is compact, #1815).
    let st = ChromeState {
        compact: false,
        toolbar_labels: true,
        ..ChromeState::default()
    };
    let ops = lay(&mut c, &st, 1600, 900);
    // Inactive buttons: a 1 px soft separator at x1 + 0.5 .. x1 + 1.5 (CPlanes ends at 170).
    let seps = ops
        .iter()
        .filter(|op| {
            matches!(op, PaintOp::Rect { rect, .. }
            if (rect[0] - 170.5).abs() < 1e-9 && (rect[2] - 171.5).abs() < 1e-9)
        })
        .count();
    assert_eq!(seps, 1, "one separator right of CPlanes");
    // The active Standard button is a rounded chip (triangles), not a plain rect.
    let plain_active = ops.iter().any(|op| {
        matches!(op, PaintOp::Rect { rect, .. }
        if (rect[0] - 7.0).abs() < 1e-9 && (rect[2] - 87.0).abs() < 1e-9)
    });
    assert!(!plain_active, "active category must be a rounded chip");
}

#[test]
fn wheel_scrolls_the_left_tool_grid_to_its_last_tools() {
    // 1280 x 480 at scale 1: the Standard grid overflows the left panel.
    let (w, h) = (1280u32, 480u32);
    let mut c = Chrome::new(&registry()).unwrap();
    let st = ChromeState::default();
    lay(&mut c, &st, w, h);
    let n = c.toolbar_tabs()[0].1.len();
    let visible = |c: &Chrome| {
        (0..n)
            .filter(|&i| {
                c.frame()
                    .rect_of(&Target::Tool(i))
                    .is_some_and(|r| r[3] > r[1])
            })
            .collect::<Vec<_>>()
    };
    let before = visible(&c);
    assert!(!before.contains(&(n - 1)), "the last tool starts hidden");
    let r = c.frame().regions.left;
    let (x, y) = ((r[0] + r[2]) / 2.0, h as f64 - (r[1] + 40.0));
    // MEASURED step: one notch moves the grid 114 px = 3 rows of 38: tool 9 (row 3)
    // lands exactly where tool 0 was.
    let top0 = c.frame().rect_of(&Target::Tool(0)).unwrap();
    assert_eq!(
        c.event(Input::Wheel { x, y, down: true }),
        vec![Action::Redraw]
    );
    lay(&mut c, &st, w, h);
    assert_eq!(c.frame().rect_of(&Target::Tool(9)).unwrap(), top0);
    let mut notches = 1;
    while !visible(&c).contains(&(n - 1)) {
        let a = c.event(Input::Wheel { x, y, down: true });
        assert_eq!(a, vec![Action::Redraw]);
        lay(&mut c, &st, w, h);
        notches += 1;
        assert!(notches < 20, "wheel never reached the last tool");
    }
    // Back up to the top again.
    for _ in 0..notches {
        c.event(Input::Wheel { x, y, down: false });
        lay(&mut c, &st, w, h);
    }
    assert_eq!(visible(&c), before);
}
