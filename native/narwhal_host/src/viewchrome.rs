// SPDX-License-Identifier: GPL-3.0-or-later
//! A viewport pane's title chip, title arrow and corner maximize/restore button, from
//! ui_core's `viewport_chrome` snapshot -- the SAME geometry today's app draws and hit
//! tests (MEASURED ui.py `draw_viewport_label` / `_publish_pane_chrome_snapshot`,
//! views.py and design.py constants below). Drawing and hit testing both read
//! [`pane_chrome`], so what is drawn is what is clicked.
//!
//! Clicks (MEASURED ui.py shell pointer routing): the chip activates the pane (double
//! click maximizes / restores), the arrow opens the title menu, the corner button
//! toggles maximize for that pane.
use narwhal_ui_core::viewport_chrome::{
    build_snapshot, ViewportChromeParams, REQ_HAS_CORNER, REQ_HAS_TITLE, REQ_MAXIMIZED,
};

/// MEASURED design.py: `TITLE_CHIP_INSET` 6 + `TITLE_CHIP_PAD_X` 10 (views.py
/// `TITLE_LABEL_PAD`), `TITLE_CHIP_PAD_Y` 6, `CHIP_RADIUS` 4.
pub const LABEL_PAD: f64 = 16.0;
pub const CHIP_PAD_X: f64 = 10.0;
pub const CHIP_PAD_Y: f64 = 6.0;
pub const CHIP_RADIUS: f64 = 4.0;
/// MEASURED views.py `TITLE_ARROW_W/HALF/H`.
pub const ARROW_W: f64 = 20.0;
pub const ARROW_HALF: f64 = 4.0;
pub const ARROW_H: f64 = 4.0;
/// MEASURED views.py `CORNER_BUTTON`, `CORNER_INSET`.
pub const CORNER_SIZE: f64 = 20.0;
pub const CORNER_INSET: f64 = 6.0;
/// MEASURED design.py `VIEWPORT_BORDER_W`: every pane is outlined.
pub const BORDER_W: f64 = 2.0;

/// One pane's chrome in WINDOW pixels (y down); rects are `[x0, y0, x1, y1]`.
#[derive(Clone, Debug, PartialEq)]
pub struct PaneChrome {
    pub chip: [f64; 4],
    pub arrow: [f64; 4],
    /// Chip + arrow (the filled title).
    pub menu: [f64; 4],
    pub triangle: [[f64; 2]; 3],
    pub corner: [f64; 4],
    /// The maximize (square) or restore (two squares) glyph.
    pub glyph: Vec<[f64; 4]>,
    /// The text's left edge and baseline.
    pub text_at: [f64; 2],
}

/// What a press on a pane's chrome hits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Chip,
    Arrow,
    Corner,
}

/// The chrome of a pane at window rect `[x0, y0, width, height]` whose title text is
/// `text_w` x `text_h` PHYSICAL px, at interface scale `scale` (HiDPI: every constant
/// above is logical px, MEASURED ui.py `uiscale.current()` scales the pane chrome).
pub fn pane_chrome(
    rect: [f64; 4],
    text_w: f64,
    text_h: f64,
    maximized: bool,
    scale: f64,
) -> PaneChrome {
    let [x0, y0, w, h] = rect;
    let k = scale;
    let params = ViewportChromeParams {
        flags: REQ_HAS_TITLE | REQ_HAS_CORNER | if maximized { REQ_MAXIMIZED } else { 0 },
        region_w: w,
        region_h: h,
        text_w,
        text_h,
        label_pad: LABEL_PAD * k,
        chip_pad_x: CHIP_PAD_X * k,
        chip_pad_y: CHIP_PAD_Y * k,
        arrow_w: ARROW_W * k,
        arrow_half: ARROW_HALF * k,
        arrow_h: ARROW_H * k,
        corner_size: CORNER_SIZE * k,
        corner_inset: CORNER_INSET * k,
        ..Default::default()
    };
    let s = build_snapshot(0, &params, &[], &[]);
    // The snapshot is region-local, y up (Blender); the window is y down.
    let r = |q: [f64; 4]| [x0 + q[0], y0 + h - q[3], x0 + q[2], y0 + h - q[1]];
    let p = |q: [f64; 2]| [x0 + q[0], y0 + h - q[1]];
    PaneChrome {
        chip: r(s.title_rect),
        arrow: r(s.arrow_rect),
        menu: r(s.menu_rect),
        triangle: s.arrow_triangle.map(p),
        corner: r(s.corner_rect),
        glyph: s.corner_glyph_segments[..s.corner_glyph_count as usize]
            .iter()
            .map(|g| {
                let a = p([g[0], g[1]]);
                let b = p([g[2], g[3]]);
                [a[0], a[1], b[0], b[1]]
            })
            .collect(),
        text_at: p([LABEL_PAD * k, s.baseline_y]),
    }
}

impl PaneChrome {
    /// MEASURED ui.py routing order: the corner button, the arrow, then the chip.
    pub fn hit(&self, x: f64, y: f64) -> Option<Hit> {
        let inside = |r: [f64; 4]| r[0] <= x && x <= r[2] && r[1] <= y && y <= r[3];
        if inside(self.corner) {
            Some(Hit::Corner)
        } else if inside(self.arrow) {
            Some(Hit::Arrow)
        } else if inside(self.chip) {
            Some(Hit::Chip)
        } else {
            None
        }
    }
}

/// Triangles filling the rounded rect `r` (window pixels, y down) with corner radius
/// `rad` (MEASURED design.py `CHIP_RADIUS`).
pub fn round_rect_tris(r: [f64; 4], rad: f64) -> Vec<[f64; 2]> {
    let rad = rad
        .min((r[2] - r[0]) / 2.0)
        .min((r[3] - r[1]) / 2.0)
        .max(0.0);
    let corners = [
        ([r[2] - rad, r[1] + rad], -90.0f64),
        ([r[2] - rad, r[3] - rad], 0.0),
        ([r[0] + rad, r[3] - rad], 90.0),
        ([r[0] + rad, r[1] + rad], 180.0),
    ];
    let mut ring = Vec::new();
    for (c, start) in corners {
        for k in 0..=4 {
            let a = (start + k as f64 * 22.5).to_radians();
            ring.push([c[0] + rad * a.cos(), c[1] + rad * a.sin()]);
        }
    }
    let centre = [(r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0];
    let mut out = Vec::new();
    for i in 0..ring.len() {
        out.push(centre);
        out.push(ring[i]);
        out.push(ring[(i + 1) % ring.len()]);
    }
    out
}

/// MEASURED views.py: the viewport tab strip `TAB_H` 18, `TAB_PAD_X` 10, `TAB_GAP` 1,
/// tab order `Perspective | Top | Front | Right` then the rest, then the `+` tab.
pub const TAB_H: f64 = 18.0;
pub const TAB_PAD_X: f64 = 10.0;
pub const TAB_GAP: f64 = 1.0;
pub const TAB_ORDER: [&str; 4] = ["Perspective", "Top", "Front", "Right"];
pub const TAB_ADD: &str = "+";

/// The tab strip along the bottom of the viewport area `[x0, y0, w, h]` (window, y
/// down): each tab's window rect `[x0, y0, x1, y1]`, from ui_core's snapshot. `widths`
/// are physical px; the strip's constants scale by `scale` (HiDPI).
pub fn tab_boxes(area: [f64; 4], widths: &[f64], add: &[bool], scale: f64) -> Vec<[f64; 4]> {
    use narwhal_ui_core::viewport_chrome::{
        ViewportChromeTabInput, ITEM_TAB, REQ_HAS_TAB_STRIP, TAB_FLAG_ADD,
    };
    let tabs: Vec<ViewportChromeTabInput> = widths
        .iter()
        .zip(add)
        .map(|(&w, &a)| ViewportChromeTabInput {
            text_width: w,
            flags: if a { TAB_FLAG_ADD } else { 0 },
            ..Default::default()
        })
        .collect();
    let params = ViewportChromeParams {
        flags: REQ_HAS_TAB_STRIP,
        tab_strip_x0: area[0],
        tab_strip_y: 0.0,
        tab_h: TAB_H * scale,
        tab_pad_x: TAB_PAD_X * scale,
        tab_gap: TAB_GAP * scale,
        ..Default::default()
    };
    let bottom = area[1] + area[3];
    build_snapshot(0, &params, &tabs, &[])
        .items
        .iter()
        .filter(|it| it.kind == ITEM_TAB)
        .map(|it| {
            [
                it.rect[0],
                bottom - it.rect[3],
                it.rect[2],
                bottom - it.rect[1],
            ]
        })
        .collect()
}

/// Tab order for pane labels: today's order first, the rest after, in pane order
/// (indices into `labels`).
pub fn tab_order(labels: &[&str]) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    for name in TAB_ORDER {
        out.extend((0..labels.len()).filter(|&k| labels[k] == name));
    }
    out.extend((0..labels.len()).filter(|&k| !TAB_ORDER.contains(&labels[k])));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_sit_along_the_bottom_in_todays_order() {
        let b = tab_boxes(
            [10.0, 20.0, 600.0, 400.0],
            &[50.0, 20.0, 7.0],
            &[false, false, true],
            1.0,
        );
        assert_eq!(b[0], [10.0, 402.0, 80.0, 420.0]);
        assert_eq!(b[1], [81.0, 402.0, 121.0, 420.0]);
        assert_eq!(b[2][0], 122.0);
        assert_eq!(
            tab_order(&["Top", "Perspective", "Front", "Right", "Custom"]),
            [1, 0, 2, 3, 4]
        );
    }

    /// The numbers today's app gets for a 400x300 pane with a 70x13 title.
    #[test]
    fn geometry_matches_todays_app() {
        let c = pane_chrome([100.0, 50.0, 400.0, 300.0], 70.0, 13.0, false, 1.0);
        // chip: x 16-10 .. 16+70+10; y from the top 10 .. 16+13+6.
        assert_eq!(c.chip, [106.0, 60.0, 196.0, 85.0]);
        assert_eq!(c.arrow, [196.0, 60.0, 216.0, 85.0]);
        assert_eq!(c.corner, [474.0, 56.0, 494.0, 76.0]);
        assert_eq!(c.glyph.len(), 4, "maximize: one square");
        assert_eq!(
            pane_chrome([0.0, 0.0, 400.0, 300.0], 70.0, 13.0, true, 1.0)
                .glyph
                .len(),
            6
        );
        assert_eq!(c.hit(480.0, 60.0), Some(Hit::Corner));
        assert_eq!(c.hit(205.0, 70.0), Some(Hit::Arrow));
        assert_eq!(c.hit(120.0, 70.0), Some(Hit::Chip));
        assert_eq!(c.hit(300.0, 200.0), None);
        // The arrow points down (window y down: the apex is lowest).
        assert!(c.triangle[2][1] > c.triangle[0][1]);
    }

    /// HiDPI: at scale 2 every chip, arrow, corner and tab dimension doubles (the
    /// text is measured in physical px already), anchored at the same pane corner.
    #[test]
    fn chrome_and_tabs_scale_with_the_interface() {
        let one = pane_chrome([0.0, 0.0, 800.0, 600.0], 70.0, 13.0, false, 1.0);
        let two = pane_chrome([0.0, 0.0, 800.0, 600.0], 140.0, 26.0, false, 2.0);
        let size = |r: [f64; 4]| [r[2] - r[0], r[3] - r[1]];
        assert_eq!(size(two.chip), size(one.chip).map(|v| 2.0 * v));
        assert_eq!(size(two.arrow), size(one.arrow).map(|v| 2.0 * v));
        assert_eq!(size(two.corner), size(one.corner).map(|v| 2.0 * v));
        assert_eq!(two.chip[0], 2.0 * one.chip[0]);
        assert_eq!(800.0 - two.corner[2], 2.0 * (800.0 - one.corner[2]));
        assert_eq!(two.text_at[0], 2.0 * one.text_at[0]);
        let a = [0.0, 0.0, 600.0, 400.0];
        let t1 = tab_boxes(a, &[50.0, 7.0], &[false, true], 1.0);
        let t2 = tab_boxes(a, &[100.0, 14.0], &[false, true], 2.0);
        for (p, q) in t1.iter().zip(&t2) {
            assert_eq!(size(*q), size(*p).map(|v| 2.0 * v));
        }
        assert_eq!(t2[1][0], 2.0 * t1[1][0]);
    }
}
