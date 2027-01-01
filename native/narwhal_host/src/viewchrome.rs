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
/// MEASURED (fresh captures at scale 1 and 1.3): today's title chip and corner button are
/// laid out in the Blender region, 1 px outside the pane's outline on every side.
pub const TITLE_REGION_GROW: f64 = 1.0;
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
/// `text_w` x `text_h` px, every length times the interface scale `s`.
pub fn pane_chrome(
    rect: [f64; 4],
    text_w: f64,
    text_h: f64,
    maximized: bool,
    s: f64,
) -> PaneChrome {
    let [x0, y0, w, h] = rect;
    let params = ViewportChromeParams {
        flags: REQ_HAS_TITLE | REQ_HAS_CORNER | if maximized { REQ_MAXIMIZED } else { 0 },
        region_w: w,
        region_h: h,
        text_w,
        text_h,
        label_pad: LABEL_PAD * s,
        chip_pad_x: CHIP_PAD_X * s,
        chip_pad_y: CHIP_PAD_Y * s,
        arrow_w: ARROW_W * s,
        arrow_half: ARROW_HALF * s,
        arrow_h: ARROW_H * s,
        corner_size: CORNER_SIZE * s,
        corner_inset: CORNER_INSET * s,
        ..Default::default()
    };
    let sc = s;
    let snap = build_snapshot(0, &params, &[], &[]);
    // The snapshot is region-local, y up (Blender); the window is y down.
    let r = |q: [f64; 4]| [x0 + q[0], y0 + h - q[3], x0 + q[2], y0 + h - q[1]];
    let p = |q: [f64; 2]| [x0 + q[0], y0 + h - q[1]];
    PaneChrome {
        chip: r(snap.title_rect),
        arrow: r(snap.arrow_rect),
        menu: r(snap.menu_rect),
        triangle: snap.arrow_triangle.map(p),
        corner: r(snap.corner_rect),
        glyph: snap.corner_glyph_segments[..snap.corner_glyph_count as usize]
            .iter()
            .map(|g| {
                let a = p([g[0], g[1]]);
                let b = p([g[2], g[3]]);
                [a[0], a[1], b[0], b[1]]
            })
            .collect(),
        text_at: p([LABEL_PAD * sc, snap.baseline_y]),
    }
}

/// OURS (#1617): the pane's top-right view controls in the title strip, left of the
/// corner button -- a magnifier (Zoom Extents for this pane), the projection chip
/// (`PERSP`/`ORTHO`, click toggles) and the chevron zone at the chip's right end
/// (click opens this pane's little menu). Rects are window pixels `[x0, y0, x1, y1]`
/// (y down), the same height as the corner button.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneControls {
    pub zoom: [f64; 4],
    pub chip: [f64; 4],
    /// The chevron zone inside the chip's right end (opens the little menu).
    pub menu: [f64; 4],
}

/// What a press on [`PaneControls`] hits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlHit {
    Zoom,
    Projection,
    Menu,
}

/// The controls' fixed logical sizes at interface scale `s`: the zoom square matches
/// the corner button, the chip fits `PERSP`/`ORTHO` plus its chevron with room to
/// breathe (a little padding each side of the label and the chevron zone).
pub const CONTROL_GAP: f64 = 4.0;
pub const CONTROL_CHIP_W: f64 = 66.0;
pub const CONTROL_MENU_W: f64 = 18.0;

/// The controls for a pane whose corner button is `corner`, when the pane is wide
/// enough that they clear `title_end` (the title chip + arrow's right edge) by
/// 8 px at scale `s`. Anchored on the corner button so the row the user sees is the
/// row that is clicked.
pub fn pane_controls(corner: [f64; 4], title_end: f64, s: f64) -> Option<PaneControls> {
    let h = corner[3] - corner[1];
    if h <= 0.0 {
        return None;
    }
    let gap = CONTROL_GAP * s;
    let zoom = [corner[0] - gap - h, corner[1], corner[0] - gap, corner[3]];
    let chip = [
        zoom[0] - gap - CONTROL_CHIP_W * s,
        corner[1],
        zoom[0] - gap,
        corner[3],
    ];
    if chip[0] < title_end + 8.0 * s {
        return None;
    }
    let menu = [chip[2] - CONTROL_MENU_W * s, chip[1], chip[2], chip[3]];
    Some(PaneControls { zoom, chip, menu })
}

impl PaneControls {
    /// The pressed control: the chevron zone first (it sits inside the chip).
    pub fn hit(&self, x: f64, y: f64) -> Option<ControlHit> {
        let inside = |r: [f64; 4]| r[0] <= x && x <= r[2] && r[1] <= y && y <= r[3];
        if inside(self.menu) {
            Some(ControlHit::Menu)
        } else if inside(self.chip) {
            Some(ControlHit::Projection)
        } else if inside(self.zoom) {
            Some(ControlHit::Zoom)
        } else {
            None
        }
    }

    /// The magnifier glyph inside `zoom` (window px, y down) as filled triangles:
    /// a smooth ring (24 segments, so it stays round at HiDPI), a thick 45-degree
    /// handle and its round end cap -- drawn with `tris` rather than 1 px line
    /// segments, so it reads as an icon instead of a jagged outline.
    pub fn magnifier_tris(&self) -> Vec<[f64; 2]> {
        let side = (self.zoom[2] - self.zoom[0]).min(self.zoom[3] - self.zoom[1]);
        let (cx, cy) = (
            (self.zoom[0] + self.zoom[2]) / 2.0,
            (self.zoom[1] + self.zoom[3]) / 2.0,
        );
        // Centre the lens a touch up-left so its handle lands bottom-right.
        let d = side * 0.06;
        let (lx, ly) = (cx - d, cy - d);
        let r_out = side * 0.24;
        let r_in = side * 0.16;
        let mut out: Vec<[f64; 2]> = Vec::new();
        let at = |a: f64, r: f64| [lx + r * a.cos(), ly + r * a.sin()];
        let n = 24;
        for k in 0..n {
            let a = (k as f64 / n as f64) * std::f64::consts::TAU;
            let b = ((k + 1) as f64 / n as f64) * std::f64::consts::TAU;
            let (oa, ob) = (at(a, r_out), at(b, r_out));
            let (ia, ib) = (at(a, r_in), at(b, r_in));
            out.extend_from_slice(&[oa, ob, ib, oa, ib, ia]);
        }
        // Handle: a thick stroke along the 45-degree diagonal with a round cap.
        let e = std::f64::consts::FRAC_1_SQRT_2;
        let half = side * 0.045;
        let start = r_in * 0.55;
        let end = r_out + side * 0.17;
        let (p0, p1) = (
            [lx + e * start, ly + e * start],
            [lx + e * end, ly + e * end],
        );
        let nrm = [-e * half, e * half];
        out.extend_from_slice(&[
            [p0[0] + nrm[0], p0[1] + nrm[1]],
            [p1[0] + nrm[0], p1[1] + nrm[1]],
            [p1[0] - nrm[0], p1[1] - nrm[1]],
            [p0[0] + nrm[0], p0[1] + nrm[1]],
            [p1[0] - nrm[0], p1[1] - nrm[1]],
            [p0[0] - nrm[0], p0[1] - nrm[1]],
        ]);
        let cap = 10;
        for k in 0..cap {
            let a = (k as f64 / cap as f64) * std::f64::consts::TAU;
            let b = ((k + 1) as f64 / cap as f64) * std::f64::consts::TAU;
            out.extend_from_slice(&[
                p1,
                [p1[0] + half * a.cos(), p1[1] + half * a.sin()],
                [p1[0] + half * b.cos(), p1[1] + half * b.sin()],
            ]);
        }
        out
    }

    /// The chip's down chevron (window px, y down) as a triangle, centred in its
    /// menu zone with a little air around it.
    pub fn chevron(&self) -> [[f64; 2]; 3] {
        let (cx, cy) = (
            (self.menu[0] + self.menu[2]) / 2.0,
            (self.menu[1] + self.menu[3]) / 2.0,
        );
        let w = (self.menu[2] - self.menu[0]) * 0.22;
        let h = (self.menu[3] - self.menu[1]) * 0.145;
        [[cx - w, cy - h], [cx + w, cy - h], [cx, cy + h]]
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
    round_rect_corners_tris(r, rad, [true, true, true, true])
}

/// [`round_rect_tris`] with each corner rounded or square: `corners` is
/// `[top-left, top-right, bottom-right, bottom-left]`. Used for hover highlights on
/// one half of a split control (the projection chip's left label and right chevron
/// zone), so the highlight follows the chip's own outline instead of drawing a
/// rounded pill inside it.
pub fn round_rect_corners_tris(r: [f64; 4], rad: f64, corners: [bool; 4]) -> Vec<[f64; 2]> {
    let rad = rad
        .min((r[2] - r[0]) / 2.0)
        .min((r[3] - r[1]) / 2.0)
        .max(0.0);
    // Clockwise: top-right, bottom-right, bottom-left, top-left.
    let arcs = [
        ([r[2] - rad, r[1] + rad], -90.0f64, [r[2], r[1]], corners[1]),
        ([r[2] - rad, r[3] - rad], 0.0, [r[2], r[3]], corners[2]),
        ([r[0] + rad, r[3] - rad], 90.0, [r[0], r[3]], corners[3]),
        ([r[0] + rad, r[1] + rad], 180.0, [r[0], r[1]], corners[0]),
    ];
    let mut ring = Vec::new();
    for (c, start, square, rounded) in arcs {
        if rounded {
            for k in 0..=4 {
                let a = (start + k as f64 * 22.5).to_radians();
                ring.push([c[0] + rad * a.cos(), c[1] + rad * a.sin()]);
            }
        } else {
            ring.push(square);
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

/// MEASURED on today's app (fresh captures at 1280 x 800, 1920 x 1048 and 2560 x 1348):
/// panes stand [`PANE_GAP`] px apart and that far from the side panels, on APP_BG, in
/// physical px at every interface scale (Blender's area gap does not follow the UI
/// scale).
pub const PANE_GAP: f64 = 5.0;
/// MEASURED at 1920 x 1048 and 2560 x 1348: the rightmost panes stop 3 px short of the
/// dock band (4 px of APP_BG before the dock card, whose edge is 1 px inside the band).
pub const PANE_GAP_RIGHT: f64 = 3.0;
/// MEASURED: below the tab strip the status bar is 3 px away.
pub const PANE_GAP_BOTTOM: f64 = narwhal_host_chrome::metrics::BODY_GAP_BOTTOM;
/// MEASURED: a pane's corners are rounded 4 px at scale 1 (Blender's area corner).
pub const PANE_RADIUS: f64 = 4.0;
/// MEASURED: the pane outline is 1 px at scale 1, 2 px at 1.3 (ceil of the scale).
pub fn pane_border_w(s: f64) -> f64 {
    s.ceil().max(1.0)
}

/// The parts of `area` (`[x, y, w, h]`, window px) no pane covers, as rects
/// `[x0, y0, x1, y1]`: the gaps between panes, filled with APP_BG.
pub fn pane_gaps(area: [f64; 4], panes: &[[f64; 4]]) -> Vec<[f64; 4]> {
    let (ax1, ay1) = (area[0] + area[2], area[1] + area[3]);
    let mut xs = vec![area[0], ax1];
    let mut ys = vec![area[1], ay1];
    for p in panes {
        xs.extend([p[0], p[0] + p[2]]);
        ys.extend([p[1], p[1] + p[3]]);
    }
    let clean = |v: &mut Vec<f64>, lo: f64, hi: f64| {
        v.retain(|x| *x >= lo && *x <= hi);
        v.sort_by(f64::total_cmp);
        v.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    };
    clean(&mut xs, area[0], ax1);
    clean(&mut ys, area[1], ay1);
    let mut out = Vec::new();
    for wy in ys.windows(2) {
        for wx in xs.windows(2) {
            let (cx, cy) = ((wx[0] + wx[1]) / 2.0, (wy[0] + wy[1]) / 2.0);
            let covered = panes
                .iter()
                .any(|p| cx > p[0] && cx < p[0] + p[2] && cy > p[1] && cy < p[1] + p[3]);
            if !covered {
                out.push([wx[0], wy[0], wx[1], wy[1]]);
            }
        }
    }
    out
}

/// The quarter-circle points of corner `c` (0 top-left, 1 top-right, 2 bottom-right,
/// 3 bottom-left) of pane `p` rounded `rad`, from one edge to the other.
fn corner_arc(p: [f64; 4], rad: f64, c: usize) -> ([f64; 2], Vec<[f64; 2]>) {
    let (x0, y0, x1, y1) = (p[0], p[1], p[0] + p[2], p[1] + p[3]);
    let (corner, centre, a0) = match c {
        0 => ([x0, y0], [x0 + rad, y0 + rad], 180.0f64),
        1 => ([x1, y0], [x1 - rad, y0 + rad], 270.0),
        2 => ([x1, y1], [x1 - rad, y1 - rad], 0.0),
        _ => ([x0, y1], [x0 + rad, y1 - rad], 90.0),
    };
    let n = 8;
    let pts = (0..=n)
        .map(|k| {
            let a = (a0 + 90.0 * k as f64 / n as f64).to_radians();
            [centre[0] + rad * a.cos(), centre[1] + rad * a.sin()]
        })
        .collect();
    (corner, pts)
}

/// Triangles (window px, y down) covering pane `p`'s four corners outside its
/// rounded outline -- painted APP_BG so the pane shows rounded.
pub fn pane_corner_masks(p: [f64; 4], rad: f64) -> Vec<[f64; 2]> {
    let mut out = Vec::new();
    for c in 0..4 {
        let (corner, arc) = corner_arc(p, rad, c);
        for w in arc.windows(2) {
            out.extend([corner, w[0], w[1]]);
        }
    }
    out
}

/// Pane `p`'s rounded outline, `bw` px wide, inside the pane: straight edges as rects
/// `[x0, y0, x1, y1]` and the corners as line segments `[ax, ay, bx, by]`.
pub fn pane_outline(p: [f64; 4], rad: f64, bw: f64) -> (Vec<[f64; 4]>, Vec<[f64; 4]>) {
    let (x0, y0, x1, y1) = (p[0], p[1], p[0] + p[2], p[1] + p[3]);
    let rects = vec![
        [x0 + rad, y0, x1 - rad, y0 + bw],
        [x0 + rad, y1 - bw, x1 - rad, y1],
        [x0, y0 + rad, x0 + bw, y1 - rad],
        [x1 - bw, y0 + rad, x1, y1 - rad],
    ];
    let mut segs = Vec::new();
    let mut k = 0.0;
    while k < bw {
        let q = [
            p[0] + k + 0.5,
            p[1] + k + 0.5,
            p[2] - 2.0 * k - 1.0,
            p[3] - 2.0 * k - 1.0,
        ];
        for c in 0..4 {
            let (_, arc) = corner_arc(q, (rad - k - 0.5).max(0.5), c);
            for w in arc.windows(2) {
                segs.push([w[0][0], w[0][1], w[1][0], w[1][1]]);
            }
        }
        k += 1.0;
    }
    (rects, segs)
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

    #[test]
    fn pane_gaps_cover_what_no_pane_does() {
        // Two panes side by side, PANE_GAP apart, inset PANE_GAP in a 100 x 50 area.
        let g = PANE_GAP;
        let a = [0.0, 0.0, 100.0, 50.0];
        let w = (100.0 - 3.0 * g) / 2.0;
        let panes = [
            [g, g, w, 50.0 - 2.0 * g],
            [2.0 * g + w, g, w, 50.0 - 2.0 * g],
        ];
        let gaps = pane_gaps(a, &panes);
        let area: f64 = gaps.iter().map(|r| (r[2] - r[0]) * (r[3] - r[1])).sum();
        let panes_area: f64 = panes.iter().map(|p| p[2] * p[3]).sum();
        assert!((area + panes_area - 5000.0).abs() < 1e-6);
        assert!(
            gaps.iter().any(|r| r[0] == g + w && r[2] == 2.0 * g + w),
            "the middle gap"
        );
    }

    /// OURS (#1617): the controls sit left of the corner button in its row, the
    /// chevron zone is the chip's right end, everything doubles at scale 2, and a
    /// pane too narrow for them beside its title has none.
    #[test]
    fn pane_controls_anchor_left_of_the_corner_button() {
        let corner = [474.0, 56.0, 494.0, 76.0];
        let c = pane_controls(corner, 216.0, 1.0).unwrap();
        assert_eq!(c.zoom, [450.0, 56.0, 470.0, 76.0]);
        assert_eq!(c.chip, [380.0, 56.0, 446.0, 76.0]);
        assert_eq!(c.menu, [428.0, 56.0, 446.0, 76.0]);
        assert_eq!(c.hit(460.0, 66.0), Some(ControlHit::Zoom));
        assert_eq!(c.hit(400.0, 66.0), Some(ControlHit::Projection));
        assert_eq!(c.hit(440.0, 66.0), Some(ControlHit::Menu));
        assert_eq!(c.hit(472.0, 66.0), None, "the gap is not a control");
        assert_eq!(c.hit(460.0, 80.0), None, "below the strip is not a control");
        // The glyphs stay inside their buttons; the magnifier is filled triangles.
        let mag = c.magnifier_tris();
        assert!(
            mag.len() >= 3 * 24 && mag.len().is_multiple_of(3),
            "{}",
            mag.len()
        );
        for p in &mag {
            assert!((c.zoom[0]..=c.zoom[2]).contains(&p[0]), "{p:?}");
            assert!((c.zoom[1]..=c.zoom[3]).contains(&p[1]), "{p:?}");
        }
        // The lens is round (24 outer points at the same distance from its centre)
        // and the handle reaches the lens's bottom-right inside the button.
        let centre = [
            (c.zoom[0] + c.zoom[2]) / 2.0 - 1.2,
            (c.zoom[1] + c.zoom[3]) / 2.0 - 1.2,
        ];
        let r: Vec<f64> = mag[..3 * 24]
            .chunks(3)
            .flat_map(|t| t.iter())
            .map(|p| ((p[0] - centre[0]).powi(2) + (p[1] - centre[1]).powi(2)).sqrt())
            .collect();
        let outer = r.iter().cloned().fold(f64::MIN, f64::max);
        let inner = r.iter().cloned().fold(f64::MAX, f64::min);
        assert!((outer - 4.8).abs() < 1e-9, "outer radius {outer}");
        assert!((inner - 3.2).abs() < 1e-9, "inner radius {inner}");
        assert!(
            mag.iter()
                .any(|p| p[0] > centre[0] + 5.0 && p[1] > centre[1] + 5.0),
            "a handle leaves the lens to the bottom-right"
        );
        for p in c.chevron() {
            assert!(
                (c.menu[0]..=c.menu[2]).contains(&p[0]) && (c.menu[1]..=c.menu[3]).contains(&p[1])
            );
        }
        // HiDPI: every length doubles.
        let two = pane_controls([948.0, 112.0, 988.0, 152.0], 432.0, 2.0).unwrap();
        let size = |r: [f64; 4]| [r[2] - r[0], r[3] - r[1]];
        assert_eq!(size(two.chip), size(c.chip).map(|v| 2.0 * v));
        assert_eq!(two.zoom[2], 940.0);
        // Too narrow beside its title: no controls.
        assert_eq!(pane_controls(corner, 390.0, 1.0), None);
        assert_eq!(pane_controls([10.0, 0.0, 10.0, 0.0], 0.0, 1.0), None);
    }

    #[test]
    fn corner_masks_stay_in_the_corner_squares() {
        let p = [10.0, 20.0, 100.0, 60.0];
        let t = pane_corner_masks(p, 4.0);
        assert_eq!(t.len(), 4 * 8 * 3);
        for q in &t {
            let near_x = q[0] <= 14.0 + 1e-9 || q[0] >= 106.0 - 1e-9;
            let near_y = q[1] <= 24.0 + 1e-9 || q[1] >= 76.0 - 1e-9;
            assert!(near_x && near_y, "{q:?}");
            let inside = (10.0..=110.0).contains(&q[0]) && (20.0..=80.0).contains(&q[1]);
            assert!(inside, "a mask covers the pane's own corner: {q:?}");
        }
        // The arc leaves the sharp corner uncovered by the pane: its farthest point
        // from the corner is rad * (sqrt 2 - 1) in from it along the diagonal.
        let d = |q: &[f64; 2]| ((q[0] - 10.0).powi(2) + (q[1] - 20.0).powi(2)).sqrt();
        let nearest_arc = t[..24]
            .iter()
            .filter(|q| d(q) > 1e-9)
            .map(d)
            .fold(f64::MAX, f64::min);
        assert!(
            (nearest_arc - 4.0 * (2f64.sqrt() - 1.0)).abs() < 1e-9,
            "{nearest_arc}"
        );
        assert_eq!(PANE_RADIUS, 4.0);
        assert_eq!(pane_border_w(1.0), 1.0);
        assert_eq!(pane_border_w(1.3), 2.0);
    }
}
