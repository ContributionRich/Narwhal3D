//! Viewport chrome geometry & immutable revisioned draw/hit snapshots (#369, #212).
//!
//! Computes title chip, title arrow, title menu union, arrow triangle, corner
//! maximize/restore button & glyph segments, viewport tab strip boxes & wheel
//! cycling, and Osnap panel layout & row hit tests once per published revision.
//! Drawing and hit testing both read the exact same immutable snapshot.

pub const MAX_TABS: usize = 256;
pub const MAX_OSNAP_ROWS: usize = 256;
pub const COORD_LIMIT: f64 = 1.0e12;

// Request flags
pub const REQ_HAS_TITLE: u32 = 1 << 0;
pub const REQ_EXPLICIT_TITLE_RECT: u32 = 1 << 1;
pub const REQ_HAS_CORNER: u32 = 1 << 2;
pub const REQ_EXPLICIT_CORNER_RECT: u32 = 1 << 3;
pub const REQ_MAXIMIZED: u32 = 1 << 4;
pub const REQ_HAS_TAB_STRIP: u32 = 1 << 5;
pub const REQ_EXPLICIT_TAB_BOXES: u32 = 1 << 6;
pub const REQ_HAS_OSNAP_PANEL: u32 = 1 << 7;
pub const REQ_EXPLICIT_OSNAP_BOXES: u32 = 1 << 8;
pub const REQ_KNOWN_FLAGS: u32 = (1 << 9) - 1;

// Reply present_mask bits
pub const PRESENT_TITLE: u32 = 1 << 0;
pub const PRESENT_CORNER: u32 = 1 << 1;
pub const PRESENT_TAB_STRIP: u32 = 1 << 2;
pub const PRESENT_OSNAP_PANEL: u32 = 1 << 3;

// Tab input/item flags
pub const TAB_FLAG_ADD: u32 = 1 << 0;
pub const TAB_FLAG_ACTIVE: u32 = 1 << 1;
pub const TAB_KNOWN_FLAGS: u32 = TAB_FLAG_ADD | TAB_FLAG_ACTIVE;

// Osnap row input/item flags
pub const OSNAP_FLAG_ON: u32 = 1 << 0;
pub const OSNAP_FLAG_IMPLEMENTED: u32 = 1 << 1;
pub const OSNAP_KNOWN_FLAGS: u32 = OSNAP_FLAG_ON | OSNAP_FLAG_IMPLEMENTED;

// Draw item kinds
pub const ITEM_TITLE_CHIP: u32 = 0;
pub const ITEM_TITLE_ARROW: u32 = 1;
pub const ITEM_TITLE_MENU: u32 = 2;
pub const ITEM_CORNER_BUTTON: u32 = 3;
pub const ITEM_TAB: u32 = 4;
pub const ITEM_OSNAP_PANEL: u32 = 5;
pub const ITEM_OSNAP_ROW: u32 = 6;

// Hit result kinds
pub const HIT_NONE: u32 = 0;
pub const HIT_TITLE_CHIP: u32 = 1;
pub const HIT_TITLE_ARROW: u32 = 2;
pub const HIT_CORNER_BUTTON: u32 = 3;
pub const HIT_TAB: u32 = 4;
pub const HIT_OSNAP_ROW: u32 = 5;

// Hit target mask bits
pub const HIT_MASK_TITLE_CHIP: u32 = 1 << 0;
pub const HIT_MASK_TITLE_ARROW: u32 = 1 << 1;
pub const HIT_MASK_CORNER_BUTTON: u32 = 1 << 2;
pub const HIT_MASK_TAB_STRIP: u32 = 1 << 3;
pub const HIT_MASK_OSNAP_PANEL: u32 = 1 << 4;
pub const HIT_MASK_ALL: u32 = (1 << 5) - 1;

pub type Rect = [f64; 4];
pub type Point = [f64; 2];
pub type Segment = [f64; 4];

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewportChromeTabInput {
    pub text_width: f64,
    pub explicit_x0: f64,
    pub explicit_x1: f64,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewportChromeOsnapInput {
    pub explicit_rect: Rect,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewportChromeItem {
    pub kind: u32,
    pub flags: u32,
    pub index: i64,
    pub rect: Rect,
    pub aux_rect: Rect,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewportChromeHit {
    pub kind: u32,
    pub flags: u32,
    pub index: i64,
    pub item_index: u64,
    pub rect: Rect,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ViewportChromeParams {
    pub flags: u32,
    pub region_w: f64,
    pub region_h: f64,
    pub text_w: f64,
    pub text_h: f64,
    pub label_pad: f64,
    pub chip_pad_x: f64,
    pub chip_pad_y: f64,
    pub arrow_w: f64,
    pub arrow_half: f64,
    pub arrow_h: f64,
    pub corner_size: f64,
    pub corner_inset: f64,
    pub explicit_title_rect: Rect,
    pub explicit_corner_rect: Rect,
    pub tab_strip_x0: f64,
    pub tab_strip_y: f64,
    pub tab_h: f64,
    pub tab_pad_x: f64,
    pub tab_gap: f64,
    pub osnap_x0: f64,
    pub osnap_y_bottom: f64,
    pub osnap_width: f64,
    pub osnap_row_h: f64,
    pub osnap_title_h: f64,
    pub osnap_pad: f64,
    pub osnap_box: f64,
    pub osnap_row_count_override: u64,
}

#[derive(Clone, Debug)]
pub struct ViewportChromeSnapshot {
    pub revision: u64,
    pub present_mask: u32,
    pub baseline_y: f64,
    pub title_rect: Rect,
    pub arrow_rect: Rect,
    pub menu_rect: Rect,
    pub arrow_triangle: [Point; 3],
    pub corner_rect: Rect,
    pub corner_glyph_segments: [Segment; 6],
    pub corner_glyph_count: u32,
    pub osnap_panel_rect: Rect,
    pub osnap_header_rect: Rect,
    pub osnap_total_height: f64,
    pub tab_count: u64,
    pub osnap_row_count: u64,
    pub items: Vec<ViewportChromeItem>,
    pub tab_flags: Vec<u32>,
    title_chip_item_idx: Option<usize>,
    title_arrow_item_idx: Option<usize>,
    corner_item_idx: Option<usize>,
    tab_item_range: (usize, usize),
    osnap_row_item_range: (usize, usize),
}

#[inline]
fn finite_coord(v: f64) -> bool {
    v.is_finite() && v.abs() <= COORD_LIMIT
}

#[inline]
fn finite_nonneg(v: f64) -> bool {
    finite_coord(v) && v >= 0.0
}

#[inline]
fn finite_rect(r: &Rect) -> bool {
    r.iter().all(|&v| finite_coord(v))
}

#[inline]
fn point_in_rect_inclusive(x: f64, y: f64, r: Rect) -> bool {
    r[0] <= x && x <= r[2] && r[1] <= y && y <= r[3]
}

#[inline]
fn point_in_rect_half_open(x: f64, y: f64, r: Rect) -> bool {
    r[0] <= x && x < r[2] && r[1] <= y && y < r[3]
}

fn compute_corner_glyph(rect: Rect, maximized: bool) -> ([Segment; 6], u32) {
    let [x0, y0, x1, y1] = rect;
    let m = (x1 - x0) * 0.28;
    let mut segs = [[0.0; 4]; 6];
    let square = |a0: f64, b0: f64, a1: f64, b1: f64, out: &mut [Segment; 6]| {
        out[0] = [a0, b0, a1, b0];
        out[1] = [a1, b0, a1, b1];
        out[2] = [a1, b1, a0, b1];
        out[3] = [a0, b1, a0, b0];
    };
    if !maximized {
        square(x0 + m, y0 + m, x1 - m, y1 - m, &mut segs);
        (segs, 4)
    } else {
        let d = (x1 - x0) * 0.12;
        square(x0 + m - d, y0 + m - d, x1 - m - d, y1 - m - d, &mut segs);
        segs[4] = [x0 + m, y1 - m + d, x1 - m + d, y1 - m + d];
        segs[5] = [x1 - m + d, y1 - m + d, x1 - m + d, y0 + m];
        (segs, 6)
    }
}

pub fn validate_inputs(
    params: &ViewportChromeParams,
    tabs: &[ViewportChromeTabInput],
    osnap_rows: &[ViewportChromeOsnapInput],
) -> Result<(), u32> {
    let f = params.flags;
    if f & !REQ_KNOWN_FLAGS != 0 {
        return Err(1);
    }
    if (f & REQ_HAS_TITLE != 0) && (f & REQ_EXPLICIT_TITLE_RECT != 0) {
        return Err(1);
    }
    if (f & REQ_HAS_CORNER != 0) && (f & REQ_EXPLICIT_CORNER_RECT != 0) {
        return Err(1);
    }
    if (f & REQ_HAS_TAB_STRIP != 0) && (f & REQ_EXPLICIT_TAB_BOXES != 0) {
        return Err(1);
    }
    if (f & REQ_HAS_OSNAP_PANEL != 0) && (f & REQ_EXPLICIT_OSNAP_BOXES != 0) {
        return Err(1);
    }

    if f & REQ_HAS_TITLE != 0 {
        if !finite_coord(params.region_h)
            || !finite_nonneg(params.text_w)
            || !finite_nonneg(params.text_h)
            || !finite_coord(params.label_pad)
            || !finite_coord(params.chip_pad_x)
            || !finite_coord(params.chip_pad_y)
            || !finite_nonneg(params.arrow_w)
            || !finite_nonneg(params.arrow_half)
            || !finite_nonneg(params.arrow_h)
        {
            return Err(1);
        }
    } else if f & REQ_EXPLICIT_TITLE_RECT != 0
        && (!finite_rect(&params.explicit_title_rect)
            || !finite_nonneg(params.arrow_w)
            || !finite_nonneg(params.arrow_half)
            || !finite_nonneg(params.arrow_h))
    {
        return Err(1);
    }

    if f & REQ_HAS_CORNER != 0 {
        if !finite_coord(params.region_w)
            || !finite_coord(params.region_h)
            || !finite_nonneg(params.corner_size)
            || !finite_coord(params.corner_inset)
        {
            return Err(1);
        }
    } else if f & REQ_EXPLICIT_CORNER_RECT != 0 && !finite_rect(&params.explicit_corner_rect) {
        return Err(1);
    }

    if f & REQ_HAS_TAB_STRIP != 0 {
        if tabs.len() > MAX_TABS {
            return Err(3);
        }
        if !finite_coord(params.tab_strip_x0)
            || !finite_coord(params.tab_strip_y)
            || !finite_nonneg(params.tab_h)
            || !finite_nonneg(params.tab_pad_x)
            || !finite_nonneg(params.tab_gap)
        {
            return Err(1);
        }
        for tab in tabs {
            if tab.reserved != 0 || (tab.flags & !TAB_KNOWN_FLAGS != 0) {
                return Err(1);
            }
            if !finite_coord(tab.text_width) {
                return Err(1);
            }
        }
    } else if f & REQ_EXPLICIT_TAB_BOXES != 0 {
        if tabs.len() > MAX_TABS {
            return Err(3);
        }
        if !finite_coord(params.tab_strip_y) || !finite_nonneg(params.tab_h) {
            return Err(1);
        }
        for tab in tabs {
            if tab.reserved != 0 || (tab.flags & !TAB_KNOWN_FLAGS != 0) {
                return Err(1);
            }
            if !finite_coord(tab.explicit_x0) || !finite_coord(tab.explicit_x1) {
                return Err(1);
            }
        }
    } else if !tabs.is_empty() {
        return Err(1);
    }

    if f & REQ_HAS_OSNAP_PANEL != 0 {
        if osnap_rows.len() > MAX_OSNAP_ROWS
            || params.osnap_row_count_override > MAX_OSNAP_ROWS as u64
        {
            return Err(3);
        }
        if !finite_coord(params.osnap_x0)
            || !finite_coord(params.osnap_y_bottom)
            || !finite_nonneg(params.osnap_width)
            || !finite_nonneg(params.osnap_row_h)
            || !finite_nonneg(params.osnap_title_h)
            || !finite_nonneg(params.osnap_pad)
            || !finite_nonneg(params.osnap_box)
        {
            return Err(1);
        }
        for row in osnap_rows {
            if row.reserved != 0 || (row.flags & !OSNAP_KNOWN_FLAGS != 0) {
                return Err(1);
            }
        }
    } else if f & REQ_EXPLICIT_OSNAP_BOXES != 0 {
        if osnap_rows.len() > MAX_OSNAP_ROWS {
            return Err(3);
        }
        for row in osnap_rows {
            if row.reserved != 0 || (row.flags & !OSNAP_KNOWN_FLAGS != 0) {
                return Err(1);
            }
            if !finite_rect(&row.explicit_rect) {
                return Err(1);
            }
        }
    } else if !osnap_rows.is_empty() {
        return Err(1);
    }

    Ok(())
}

pub fn build_snapshot(
    revision: u64,
    params: &ViewportChromeParams,
    tabs: &[ViewportChromeTabInput],
    osnap_rows: &[ViewportChromeOsnapInput],
) -> ViewportChromeSnapshot {
    let f = params.flags;
    let mut present_mask = 0u32;
    let mut baseline_y = 0.0;
    let mut title_rect = [0.0; 4];
    let mut arrow_rect = [0.0; 4];
    let mut menu_rect = [0.0; 4];
    let mut arrow_triangle = [[0.0; 2]; 3];
    let mut corner_rect = [0.0; 4];
    let mut corner_glyph_segments = [[0.0; 4]; 6];
    let mut corner_glyph_count = 0u32;
    let mut osnap_panel_rect = [0.0; 4];
    let mut osnap_header_rect = [0.0; 4];
    let mut osnap_total_height = 0.0;

    let mut items = Vec::with_capacity(5 + tabs.len() + osnap_rows.len());
    let mut title_chip_item_idx = None;
    let mut title_arrow_item_idx = None;
    let mut corner_item_idx = None;

    if (f & REQ_HAS_TITLE != 0) || (f & REQ_EXPLICIT_TITLE_RECT != 0) {
        present_mask |= PRESENT_TITLE;
        if f & REQ_HAS_TITLE != 0 {
            baseline_y = params.region_h - params.label_pad - params.text_h;
            title_rect = [
                params.label_pad - params.chip_pad_x,
                baseline_y - params.chip_pad_y,
                params.label_pad + params.text_w + params.chip_pad_x,
                baseline_y + params.text_h + params.chip_pad_y,
            ];
        } else {
            title_rect = params.explicit_title_rect;
        }
        arrow_rect = [
            title_rect[2],
            title_rect[1],
            title_rect[2] + params.arrow_w,
            title_rect[3],
        ];
        menu_rect = [title_rect[0], title_rect[1], arrow_rect[2], title_rect[3]];
        let cx = (arrow_rect[0] + arrow_rect[2]) / 2.0;
        let cy = (arrow_rect[1] + arrow_rect[3]) / 2.0;
        arrow_triangle = [
            [cx - params.arrow_half, cy + params.arrow_h / 2.0],
            [cx + params.arrow_half, cy + params.arrow_h / 2.0],
            [cx, cy - params.arrow_h / 2.0],
        ];
        title_chip_item_idx = Some(items.len());
        items.push(ViewportChromeItem {
            kind: ITEM_TITLE_CHIP,
            flags: 0,
            index: -1,
            rect: title_rect,
            aux_rect: [0.0; 4],
        });
        title_arrow_item_idx = Some(items.len());
        items.push(ViewportChromeItem {
            kind: ITEM_TITLE_ARROW,
            flags: 0,
            index: -1,
            rect: arrow_rect,
            aux_rect: [0.0; 4],
        });
        items.push(ViewportChromeItem {
            kind: ITEM_TITLE_MENU,
            flags: 0,
            index: -1,
            rect: menu_rect,
            aux_rect: [0.0; 4],
        });
    }

    if (f & REQ_HAS_CORNER != 0) || (f & REQ_EXPLICIT_CORNER_RECT != 0) {
        present_mask |= PRESENT_CORNER;
        if f & REQ_HAS_CORNER != 0 {
            let x1 = params.region_w - params.corner_inset;
            let y1 = params.region_h - params.corner_inset;
            corner_rect = [x1 - params.corner_size, y1 - params.corner_size, x1, y1];
        } else {
            corner_rect = params.explicit_corner_rect;
        }
        let (segs, count) = compute_corner_glyph(corner_rect, f & REQ_MAXIMIZED != 0);
        corner_glyph_segments = segs;
        corner_glyph_count = count;
        corner_item_idx = Some(items.len());
        items.push(ViewportChromeItem {
            kind: ITEM_CORNER_BUTTON,
            flags: u32::from(f & REQ_MAXIMIZED != 0),
            index: -1,
            rect: corner_rect,
            aux_rect: [0.0; 4],
        });
    }

    let tab_start = items.len();
    let mut tab_flags = Vec::new();
    if (f & REQ_HAS_TAB_STRIP != 0) || (f & REQ_EXPLICIT_TAB_BOXES != 0) {
        present_mask |= PRESENT_TAB_STRIP;
        tab_flags.reserve(tabs.len());
        let mut x = params.tab_strip_x0;
        let y0 = params.tab_strip_y;
        let y1 = y0 + params.tab_h;
        for (i, tab) in tabs.iter().enumerate() {
            let rect = if f & REQ_HAS_TAB_STRIP != 0 {
                let w = tab.text_width.max(0.0) + 2.0 * params.tab_pad_x;
                let r = [x, y0, x + w, y1];
                x += w + params.tab_gap;
                r
            } else {
                [tab.explicit_x0, y0, tab.explicit_x1, y1]
            };
            tab_flags.push(tab.flags);
            items.push(ViewportChromeItem {
                kind: ITEM_TAB,
                flags: tab.flags,
                index: i as i64,
                rect,
                aux_rect: [0.0; 4],
            });
        }
    }
    let tab_end = items.len();

    let mut osnap_start = items.len();
    let mut osnap_end = items.len();
    if (f & REQ_HAS_OSNAP_PANEL != 0) || (f & REQ_EXPLICIT_OSNAP_BOXES != 0) {
        present_mask |= PRESENT_OSNAP_PANEL;
        if f & REQ_HAS_OSNAP_PANEL != 0 {
            let n_rows = if !osnap_rows.is_empty() {
                osnap_rows.len() as u64
            } else {
                params.osnap_row_count_override
            };
            osnap_total_height = params.osnap_title_h
                + params.osnap_pad
                + (n_rows as f64) * params.osnap_row_h
                + params.osnap_pad;
            let y_top = params.osnap_y_bottom + osnap_total_height;
            osnap_panel_rect = [
                params.osnap_x0,
                params.osnap_y_bottom,
                params.osnap_x0 + params.osnap_width,
                y_top,
            ];
            osnap_header_rect = [
                params.osnap_x0,
                y_top - params.osnap_title_h,
                params.osnap_x0 + params.osnap_width,
                y_top,
            ];
            items.push(ViewportChromeItem {
                kind: ITEM_OSNAP_PANEL,
                flags: 0,
                index: -1,
                rect: osnap_panel_rect,
                aux_rect: osnap_header_rect,
            });
            osnap_start = items.len();
            for (i, row) in osnap_rows.iter().enumerate() {
                let top = y_top
                    - params.osnap_title_h
                    - params.osnap_pad
                    - (i as f64) * params.osnap_row_h;
                let row_y0 = top - params.osnap_row_h;
                let row_rect = [
                    params.osnap_x0,
                    row_y0,
                    params.osnap_x0 + params.osnap_width,
                    top,
                ];
                let cx = params.osnap_x0 + params.osnap_pad;
                let cy = row_y0 + ((params.osnap_row_h - params.osnap_box) / 2.0).floor();
                let checkbox_rect = [cx, cy, cx + params.osnap_box, cy + params.osnap_box];
                items.push(ViewportChromeItem {
                    kind: ITEM_OSNAP_ROW,
                    flags: row.flags,
                    index: i as i64,
                    rect: row_rect,
                    aux_rect: checkbox_rect,
                });
            }
            osnap_end = items.len();
        } else {
            osnap_start = items.len();
            for (i, row) in osnap_rows.iter().enumerate() {
                items.push(ViewportChromeItem {
                    kind: ITEM_OSNAP_ROW,
                    flags: row.flags,
                    index: i as i64,
                    rect: row.explicit_rect,
                    aux_rect: [0.0; 4],
                });
            }
            osnap_end = items.len();
        }
    }

    ViewportChromeSnapshot {
        revision,
        present_mask,
        baseline_y,
        title_rect,
        arrow_rect,
        menu_rect,
        arrow_triangle,
        corner_rect,
        corner_glyph_segments,
        corner_glyph_count,
        osnap_panel_rect,
        osnap_header_rect,
        osnap_total_height,
        tab_count: tabs.len() as u64,
        osnap_row_count: osnap_rows.len() as u64,
        items,
        tab_flags,
        title_chip_item_idx,
        title_arrow_item_idx,
        corner_item_idx,
        tab_item_range: (tab_start, tab_end),
        osnap_row_item_range: (osnap_start, osnap_end),
    }
}

impl ViewportChromeSnapshot {
    pub fn hit(&self, target_mask: u32, x: f64, y: f64) -> ViewportChromeHit {
        let none = ViewportChromeHit {
            kind: HIT_NONE,
            flags: 0,
            index: -1,
            item_index: 0,
            rect: [0.0; 4],
        };
        if !x.is_finite() || !y.is_finite() {
            return none;
        }
        // Check arrow before title chip so shared x1 boundary favors arrow when both are requested,
        // matching ui.py's dispatch (`pane_title_arrow_at` before `pane_title_at`).
        if target_mask & HIT_MASK_TITLE_ARROW != 0 {
            if let Some(idx) = self.title_arrow_item_idx {
                let item = self.items[idx];
                if point_in_rect_inclusive(x, y, item.rect) {
                    return ViewportChromeHit {
                        kind: HIT_TITLE_ARROW,
                        flags: item.flags,
                        index: item.index,
                        item_index: idx as u64,
                        rect: item.rect,
                    };
                }
            }
        }
        if target_mask & HIT_MASK_TITLE_CHIP != 0 {
            if let Some(idx) = self.title_chip_item_idx {
                let item = self.items[idx];
                if point_in_rect_inclusive(x, y, item.rect) {
                    return ViewportChromeHit {
                        kind: HIT_TITLE_CHIP,
                        flags: item.flags,
                        index: item.index,
                        item_index: idx as u64,
                        rect: item.rect,
                    };
                }
            }
        }
        if target_mask & HIT_MASK_CORNER_BUTTON != 0 {
            if let Some(idx) = self.corner_item_idx {
                let item = self.items[idx];
                if point_in_rect_inclusive(x, y, item.rect) {
                    return ViewportChromeHit {
                        kind: HIT_CORNER_BUTTON,
                        flags: item.flags,
                        index: item.index,
                        item_index: idx as u64,
                        rect: item.rect,
                    };
                }
            }
        }
        if target_mask & HIT_MASK_TAB_STRIP != 0 {
            let (start, end) = self.tab_item_range;
            for idx in start..end {
                let item = self.items[idx];
                if point_in_rect_half_open(x, y, item.rect) {
                    return ViewportChromeHit {
                        kind: HIT_TAB,
                        flags: item.flags,
                        index: item.index,
                        item_index: idx as u64,
                        rect: item.rect,
                    };
                }
            }
        }
        if target_mask & HIT_MASK_OSNAP_PANEL != 0 {
            let (start, end) = self.osnap_row_item_range;
            for idx in start..end {
                let item = self.items[idx];
                if point_in_rect_half_open(x, y, item.rect) {
                    return ViewportChromeHit {
                        kind: HIT_OSNAP_ROW,
                        flags: item.flags,
                        index: item.index,
                        item_index: idx as u64,
                        rect: item.rect,
                    };
                }
            }
        }
        none
    }

    pub fn cycle_tab(&self, current_index: i64, delta: i64) -> i64 {
        let real: Vec<usize> = self
            .tab_flags
            .iter()
            .enumerate()
            .filter_map(|(i, &fl)| {
                if fl & TAB_FLAG_ADD == 0 {
                    Some(i)
                } else {
                    None
                }
            })
            .collect();
        if real.is_empty() {
            return -1;
        }
        if current_index >= 0 {
            if let Some(pos) = real.iter().position(|&idx| idx as i64 == current_index) {
                let n = real.len() as i128;
                let next_pos = ((pos as i128) + (delta as i128)).rem_euclid(n) as usize;
                return real[next_pos] as i64;
            }
        }
        if delta > 0 {
            real.first().copied().map_or(-1, |idx| idx as i64)
        } else {
            real.last().copied().map_or(-1, |idx| idx as i64)
        }
    }
}
