//! Layers panel list layout, bounded scrolling, Unicode filtering, and
//! interaction state machine (#374).
//!
//! Pure portable Rust logic with zero panics and zero host dependencies.
//! Geometry follows the right dock's bottom-left region coordinate system
//! (y upward) with half-open hit boxes `[x0, x1) x [y0, y1)`.

pub const DEFAULT_HEADER_H: f64 = 24.0;
pub const DEFAULT_ROW_H: f64 = 26.0;
pub const DEFAULT_NAME_COL_W: f64 = 108.0;
pub const DEFAULT_NARROW_COL_W: f64 = 20.0;
pub const DEFAULT_SEARCH_H: f64 = 26.0;
pub const DEFAULT_SEARCH_PAD: f64 = 6.0;
pub const DEFAULT_COLUMN_COUNT: usize = 6;

pub const MAX_LAYERS: usize = 100_000;
pub const MAX_COLUMNS: usize = 64;

/// Column indices matching `rightpanel.COLUMNS`:
/// `("Name", "Current", "Color", "On", "Lock", "Menu")`.
pub const COL_NAME: i64 = 0;
pub const COL_CURRENT: i64 = 1;
pub const COL_COLOR: i64 = 2;
pub const COL_ON: i64 = 3;
pub const COL_LOCK: i64 = 4;
pub const COL_MENU: i64 = 5;

/// Click / press actions returned to the host to execute via layer commands.
pub const ACTION_NONE: u32 = 0;
pub const ACTION_BEGIN_RENAME: u32 = 1;
pub const ACTION_SET_CURRENT: u32 = 2;
pub const ACTION_TOGGLE_VISIBLE: u32 = 3;
pub const ACTION_TOGGLE_LOCKED: u32 = 4;
pub const ACTION_PICK_COLOR: u32 = 5;
pub const ACTION_OPEN_MENU: u32 = 6;

/// Press reply flags.
pub const PRESS_FLAG_COMMIT_RENAME_FIRST: u32 = 1 << 0;

/// Key kinds passed into rename/search key handlers.
pub const KEY_OTHER: u32 = 0;
pub const KEY_ENTER: u32 = 1;
pub const KEY_TAB: u32 = 2;
pub const KEY_INSERT: u32 = 3;
pub const KEY_ESC: u32 = 4;
pub const KEY_BACK: u32 = 5;
pub const KEY_DELETE: u32 = 6;
pub const KEY_SELECT_ALL: u32 = 7;
pub const KEY_LEFT: u32 = 8;
pub const KEY_RIGHT: u32 = 9;
pub const KEY_HOME: u32 = 10;
pub const KEY_END: u32 = 11;
pub const KEY_CHAR: u32 = 12;
pub const KEY_PASTE: u32 = 13;

/// Key actions returned by rename/search key handlers.
pub const KEY_ACTION_UNHANDLED: u32 = 0;
pub const KEY_ACTION_COMMIT: u32 = 1;
pub const KEY_ACTION_COMMIT_AND_NEW: u32 = 2;
pub const KEY_ACTION_CANCEL: u32 = 3;
pub const KEY_ACTION_BACKSPACE: u32 = 4;
pub const KEY_ACTION_DELETE: u32 = 5;
pub const KEY_ACTION_SELECT_ALL: u32 = 6;
pub const KEY_ACTION_MOVE_LEFT: u32 = 7;
pub const KEY_ACTION_MOVE_RIGHT: u32 = 8;
pub const KEY_ACTION_HOME: u32 = 9;
pub const KEY_ACTION_END: u32 = 10;
pub const KEY_ACTION_INSERT: u32 = 11;
pub const KEY_ACTION_NOOP_HANDLED: u32 = 12;
pub const KEY_ACTION_BLUR: u32 = 13;
pub const KEY_ACTION_CLEAR_AND_BLUR: u32 = 14;

/// Key action flags.
pub const KEY_FLAG_SELECT: u32 = 1 << 0;
pub const KEY_FLAG_REDRAW: u32 = 1 << 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayersMetrics {
    pub header_h: f64,
    pub row_h: f64,
    pub name_col_w: f64,
    pub narrow_col_w: f64,
    pub search_h: f64,
    pub search_pad: f64,
    pub column_count: u32,
    pub reserved: u32,
}

impl Default for LayersMetrics {
    fn default() -> Self {
        Self {
            header_h: DEFAULT_HEADER_H,
            row_h: DEFAULT_ROW_H,
            name_col_w: DEFAULT_NAME_COL_W,
            narrow_col_w: DEFAULT_NARROW_COL_W,
            search_h: DEFAULT_SEARCH_H,
            search_pad: DEFAULT_SEARCH_PAD,
            column_count: DEFAULT_COLUMN_COUNT as u32,
            reserved: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayersCell {
    pub index: i64,
    pub rect: [f64; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayersDivider {
    pub x: f64,
    pub y0: f64,
    pub y1: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayersLayoutOutput {
    pub has_search: bool,
    pub search: [f64; 4],
    pub header: [f64; 4],
    pub viewport: [f64; 4],
    pub list: [f64; 4],
    pub cells: Vec<LayersCell>,
    pub hit_cells: Vec<LayersCell>,
    pub dividers: Vec<LayersDivider>,
    pub offset: f64,
    pub max_offset: f64,
    pub content_extent: f64,
    pub total: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PressOutcome {
    pub action: u32,
    pub flags: u32,
    pub new_last_click_time: f64,
    pub new_last_click_row: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyOutcome {
    pub action: u32,
    pub flags: u32,
}

pub fn finite_rect(r: [f64; 4]) -> bool {
    r.iter().all(|v| v.is_finite())
}

pub fn validate_metrics(m: &LayersMetrics, require_positive_row_h: bool) -> bool {
    if m.reserved != 0 || m.column_count as usize > MAX_COLUMNS {
        return false;
    }
    let vals = [
        m.header_h,
        m.row_h,
        m.name_col_w,
        m.narrow_col_w,
        m.search_h,
        m.search_pad,
    ];
    if !vals.iter().all(|v| v.is_finite()) {
        return false;
    }
    if m.header_h < 0.0 || m.name_col_w < 0.0 || m.narrow_col_w < 0.0 {
        return false;
    }
    if m.search_h < 0.0 || m.search_pad < 0.0 {
        return false;
    }
    if require_positive_row_h && m.row_h <= 0.0 {
        return false;
    }
    true
}

/// Responsive Name-column width; `width == None` preserves `metrics.name_col_w`.
pub fn name_column_width(width: Option<f64>, count: usize, metrics: &LayersMetrics) -> f64 {
    match width {
        None => metrics.name_col_w,
        Some(w) => {
            let fixed = count.saturating_sub(1) as f64 * metrics.narrow_col_w;
            metrics.name_col_w.max(w - fixed)
        }
    }
}

/// `(x0, x1)` of column `index` within the list, `0 = Name`.
pub fn column_x(
    index: i64,
    width: Option<f64>,
    count: usize,
    metrics: &LayersMetrics,
) -> (f64, f64) {
    let name_w = name_column_width(width, count, metrics);
    if index <= 0 {
        return (0.0, name_w);
    }
    let x0 = name_w + (index - 1) as f64 * metrics.narrow_col_w;
    (x0, x0 + metrics.narrow_col_w)
}

/// Vertical column divider x-positions relative to the list's left edge.
pub fn column_dividers(count: usize, width: Option<f64>, metrics: &LayersMetrics) -> Vec<f64> {
    if count <= 1 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(count - 1);
    for i in 1..count {
        out.push(column_x(i as i64, width, count, metrics).0);
    }
    out
}

/// `(x0, y0, x1, y1)` of one column's cell inside a row box.
pub fn cell_rect(row_box: [f64; 4], index: i64, count: usize, metrics: &LayersMetrics) -> [f64; 4] {
    let [rx0, ry0, rx1, ry1] = row_box;
    let width = (rx1 - rx0).max(0.0);
    let (cx0, cx1) = column_x(index, Some(width), count, metrics);
    [rx0 + cx0, ry0, (rx0 + cx1).min(rx1), ry1]
}

/// Lay the Layers list out inside `body` (`[bx0, by0, bx1, by1]`, y upward).
pub fn list_layout(body: [f64; 4], n_rows: i64, metrics: &LayersMetrics) -> LayersLayoutOutput {
    let [bx0, by0, bx1, by1] = body;
    let width = (bx1 - bx0).max(0.0);
    let header_h = metrics.header_h.min((by1 - by0).max(0.0));
    let header = [bx0, by1 - header_h, bx1, by1];

    let count = n_rows.max(0).min(MAX_LAYERS as i64) as usize;
    let mut rows = Vec::new();
    let top = by1 - header_h;
    if metrics.row_h > 0.0 {
        for i in 0..count {
            let y1 = top - (i as f64) * metrics.row_h;
            let y0 = y1 - metrics.row_h;
            if y0 < by0 {
                break;
            }
            rows.push(LayersCell {
                index: i as i64,
                rect: [bx0, y0, bx1, y1],
            });
        }
    }

    let bottom = rows.last().map_or(header[1], |r| r.rect[1]);
    let col_count = metrics.column_count as usize;
    let dividers = column_dividers(col_count, Some(width), metrics)
        .into_iter()
        .filter(|&x| x < width)
        .map(|x| LayersDivider {
            x: bx0 + x,
            y0: bottom,
            y1: by1,
        })
        .collect();

    let total = rows.len() as u64;
    LayersLayoutOutput {
        has_search: false,
        search: [0.0; 4],
        header,
        viewport: [bx0, by0, bx1, header[1]],
        list: [bx0, bottom, bx1, by1],
        hit_cells: rows.clone(),
        cells: rows,
        dividers,
        offset: 0.0,
        max_offset: 0.0,
        content_extent: 0.0,
        total,
    }
}

/// Split the Layers body: a search field along the top, the list below it.
pub fn layers_layout(body: [f64; 4], n_rows: i64, metrics: &LayersMetrics) -> LayersLayoutOutput {
    let [bx0, by0, bx1, by1] = body;
    if by1 - by0 < metrics.search_h + 2.0 * metrics.search_pad + metrics.header_h {
        let mut out = list_layout(body, n_rows, metrics);
        out.has_search = false;
        out.search = [0.0; 4];
        return out;
    }
    let search = [
        bx0 + metrics.search_pad,
        by1 - metrics.search_pad - metrics.search_h,
        bx1 - metrics.search_pad,
        by1 - metrics.search_pad,
    ];
    let mut out = list_layout(
        [bx0, by0, bx1, search[1] - metrics.search_pad],
        n_rows,
        metrics,
    );
    out.has_search = true;
    out.search = search;
    out
}

/// Bounded scroll offset `(offset, max_offset)` matching `toolbars.bounded_scroll_offset`.
pub fn bounded_scroll_offset(offset: f64, content_extent: f64, viewport_extent: f64) -> (f64, f64) {
    let maximum = (content_extent - viewport_extent.max(0.0)).max(0.0);
    let clamped = offset.max(0.0).min(maximum);
    (clamped, maximum)
}

/// Fixed-row Layers scroll layout with stationary search/header and clipped hit boxes.
pub fn layers_scroll_layout(
    body: [f64; 4],
    indices: &[i64],
    offset: f64,
    metrics: &LayersMetrics,
) -> Result<LayersLayoutOutput, u32> {
    if !validate_metrics(metrics, true) || !finite_rect(body) || !offset.is_finite() {
        return Err(1);
    }
    if indices.len() > MAX_LAYERS {
        return Err(3);
    }

    let furniture = layers_layout(body, 0, metrics);
    let header = furniture.header;
    let viewport = [body[0], body[1], body[2], header[1]];
    let extent = (indices.len() as f64) * metrics.row_h;
    let (clamped_offset, maximum) =
        bounded_scroll_offset(offset, extent, viewport[3] - viewport[1]);

    let [vx0, vy0, vx1, vy1] = viewport;
    let mut visible = Vec::new();
    let mut hits = Vec::new();
    for (slot, &index) in indices.iter().enumerate() {
        let x0 = body[0];
        let y0 = header[1] - ((slot + 1) as f64) * metrics.row_h + clamped_offset;
        let x1 = body[2];
        let y1 = header[1] - (slot as f64) * metrics.row_h + clamped_offset;
        let cx0 = vx0.max(x0);
        let cy0 = vy0.max(y0);
        let cx1 = vx1.min(x1);
        let cy1 = vy1.min(y1);
        if cx0 < cx1 && cy0 < cy1 {
            visible.push(LayersCell {
                index,
                rect: [x0, y0, x1, y1],
            });
            hits.push(LayersCell {
                index,
                rect: [cx0, cy0, cx1, cy1],
            });
        }
    }

    let width = (body[2] - body[0]).max(0.0);
    let col_count = metrics.column_count as usize;
    let dividers = column_dividers(col_count, Some(width), metrics)
        .into_iter()
        .filter(|&x| x < width)
        .map(|x| LayersDivider {
            x: body[0] + x,
            y0: body[1],
            y1: header[3],
        })
        .collect();

    Ok(LayersLayoutOutput {
        has_search: furniture.has_search,
        search: furniture.search,
        header,
        viewport,
        list: [body[0], body[1], body[2], header[3]],
        cells: visible,
        hit_cells: hits,
        dividers,
        offset: clamped_offset,
        max_offset: maximum,
        content_extent: extent,
        total: indices.len() as u64,
    })
}

/// Half-open point-in-box test `[x0, x1) x [y0, y1)`.
pub fn point_in_rect(x: f64, y: f64, r: [f64; 4]) -> bool {
    x >= r[0] && x < r[2] && y >= r[1] && y < r[3]
}

/// Index of the row containing `(x, y)`, or `None`.
pub fn hit_row(x: f64, y: f64, rows: &[LayersCell]) -> Option<usize> {
    rows.iter().position(|c| point_in_rect(x, y, c.rect))
}

/// Column index for `x` within `row_box`, or `None` past the last column.
pub fn hit_column(
    x: f64,
    row_box: [f64; 4],
    count: usize,
    metrics: &LayersMetrics,
) -> Option<usize> {
    let rx0 = row_box[0];
    let width = (row_box[2] - rx0).max(0.0);
    for i in 0..count {
        let (cx0, cx1) = column_x(i as i64, Some(width), count, metrics);
        if rx0 + cx0 <= x && x < rx0 + cx1 {
            return Some(i);
        }
    }
    None
}

/// `(original_layer_index, column_index)` from recorded scroll layout cells.
pub fn layers_scroll_hit(
    x: f64,
    y: f64,
    cells: &[LayersCell],
    hit_cells: &[LayersCell],
    count: usize,
    metrics: &LayersMetrics,
) -> Option<(i64, usize)> {
    let hit = hit_cells.iter().find(|c| point_in_rect(x, y, c.rect))?;
    let row = cells.iter().find(|c| c.index == hit.index)?;
    let col = hit_column(x, row.rect, count, metrics)?;
    Some((hit.index, col))
}

/// Full Unicode default case folding, equal to Python `str.casefold()`.
///
/// DERIVED: the Unicode 15.1.0 full case-fold exceptions to Rust lowercase, generated from
/// bundled CPython 3.13 Unicode data (same table as `automation_core::group_casefold`;
/// ui_core may depend only on serde_json, so the table is carried here).
pub fn casefold_str(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\u{b5}' => out.push('\u{3bc}'),
            '\u{df}' => out.push_str("\u{73}\u{73}"),
            '\u{149}' => out.push_str("\u{2bc}\u{6e}"),
            '\u{17f}' => out.push('\u{73}'),
            '\u{1f0}' => out.push_str("\u{6a}\u{30c}"),
            '\u{345}' => out.push('\u{3b9}'),
            '\u{390}' => out.push_str("\u{3b9}\u{308}\u{301}"),
            '\u{3b0}' => out.push_str("\u{3c5}\u{308}\u{301}"),
            '\u{3c2}' => out.push('\u{3c3}'),
            '\u{3d0}' => out.push('\u{3b2}'),
            '\u{3d1}' => out.push('\u{3b8}'),
            '\u{3d5}' => out.push('\u{3c6}'),
            '\u{3d6}' => out.push('\u{3c0}'),
            '\u{3f0}' => out.push('\u{3ba}'),
            '\u{3f1}' => out.push('\u{3c1}'),
            '\u{3f5}' => out.push('\u{3b5}'),
            '\u{587}' => out.push_str("\u{565}\u{582}"),
            '\u{13a0}' => out.push('\u{13a0}'),
            '\u{13a1}' => out.push('\u{13a1}'),
            '\u{13a2}' => out.push('\u{13a2}'),
            '\u{13a3}' => out.push('\u{13a3}'),
            '\u{13a4}' => out.push('\u{13a4}'),
            '\u{13a5}' => out.push('\u{13a5}'),
            '\u{13a6}' => out.push('\u{13a6}'),
            '\u{13a7}' => out.push('\u{13a7}'),
            '\u{13a8}' => out.push('\u{13a8}'),
            '\u{13a9}' => out.push('\u{13a9}'),
            '\u{13aa}' => out.push('\u{13aa}'),
            '\u{13ab}' => out.push('\u{13ab}'),
            '\u{13ac}' => out.push('\u{13ac}'),
            '\u{13ad}' => out.push('\u{13ad}'),
            '\u{13ae}' => out.push('\u{13ae}'),
            '\u{13af}' => out.push('\u{13af}'),
            '\u{13b0}' => out.push('\u{13b0}'),
            '\u{13b1}' => out.push('\u{13b1}'),
            '\u{13b2}' => out.push('\u{13b2}'),
            '\u{13b3}' => out.push('\u{13b3}'),
            '\u{13b4}' => out.push('\u{13b4}'),
            '\u{13b5}' => out.push('\u{13b5}'),
            '\u{13b6}' => out.push('\u{13b6}'),
            '\u{13b7}' => out.push('\u{13b7}'),
            '\u{13b8}' => out.push('\u{13b8}'),
            '\u{13b9}' => out.push('\u{13b9}'),
            '\u{13ba}' => out.push('\u{13ba}'),
            '\u{13bb}' => out.push('\u{13bb}'),
            '\u{13bc}' => out.push('\u{13bc}'),
            '\u{13bd}' => out.push('\u{13bd}'),
            '\u{13be}' => out.push('\u{13be}'),
            '\u{13bf}' => out.push('\u{13bf}'),
            '\u{13c0}' => out.push('\u{13c0}'),
            '\u{13c1}' => out.push('\u{13c1}'),
            '\u{13c2}' => out.push('\u{13c2}'),
            '\u{13c3}' => out.push('\u{13c3}'),
            '\u{13c4}' => out.push('\u{13c4}'),
            '\u{13c5}' => out.push('\u{13c5}'),
            '\u{13c6}' => out.push('\u{13c6}'),
            '\u{13c7}' => out.push('\u{13c7}'),
            '\u{13c8}' => out.push('\u{13c8}'),
            '\u{13c9}' => out.push('\u{13c9}'),
            '\u{13ca}' => out.push('\u{13ca}'),
            '\u{13cb}' => out.push('\u{13cb}'),
            '\u{13cc}' => out.push('\u{13cc}'),
            '\u{13cd}' => out.push('\u{13cd}'),
            '\u{13ce}' => out.push('\u{13ce}'),
            '\u{13cf}' => out.push('\u{13cf}'),
            '\u{13d0}' => out.push('\u{13d0}'),
            '\u{13d1}' => out.push('\u{13d1}'),
            '\u{13d2}' => out.push('\u{13d2}'),
            '\u{13d3}' => out.push('\u{13d3}'),
            '\u{13d4}' => out.push('\u{13d4}'),
            '\u{13d5}' => out.push('\u{13d5}'),
            '\u{13d6}' => out.push('\u{13d6}'),
            '\u{13d7}' => out.push('\u{13d7}'),
            '\u{13d8}' => out.push('\u{13d8}'),
            '\u{13d9}' => out.push('\u{13d9}'),
            '\u{13da}' => out.push('\u{13da}'),
            '\u{13db}' => out.push('\u{13db}'),
            '\u{13dc}' => out.push('\u{13dc}'),
            '\u{13dd}' => out.push('\u{13dd}'),
            '\u{13de}' => out.push('\u{13de}'),
            '\u{13df}' => out.push('\u{13df}'),
            '\u{13e0}' => out.push('\u{13e0}'),
            '\u{13e1}' => out.push('\u{13e1}'),
            '\u{13e2}' => out.push('\u{13e2}'),
            '\u{13e3}' => out.push('\u{13e3}'),
            '\u{13e4}' => out.push('\u{13e4}'),
            '\u{13e5}' => out.push('\u{13e5}'),
            '\u{13e6}' => out.push('\u{13e6}'),
            '\u{13e7}' => out.push('\u{13e7}'),
            '\u{13e8}' => out.push('\u{13e8}'),
            '\u{13e9}' => out.push('\u{13e9}'),
            '\u{13ea}' => out.push('\u{13ea}'),
            '\u{13eb}' => out.push('\u{13eb}'),
            '\u{13ec}' => out.push('\u{13ec}'),
            '\u{13ed}' => out.push('\u{13ed}'),
            '\u{13ee}' => out.push('\u{13ee}'),
            '\u{13ef}' => out.push('\u{13ef}'),
            '\u{13f0}' => out.push('\u{13f0}'),
            '\u{13f1}' => out.push('\u{13f1}'),
            '\u{13f2}' => out.push('\u{13f2}'),
            '\u{13f3}' => out.push('\u{13f3}'),
            '\u{13f4}' => out.push('\u{13f4}'),
            '\u{13f5}' => out.push('\u{13f5}'),
            '\u{13f8}' => out.push('\u{13f0}'),
            '\u{13f9}' => out.push('\u{13f1}'),
            '\u{13fa}' => out.push('\u{13f2}'),
            '\u{13fb}' => out.push('\u{13f3}'),
            '\u{13fc}' => out.push('\u{13f4}'),
            '\u{13fd}' => out.push('\u{13f5}'),
            '\u{1c80}' => out.push('\u{432}'),
            '\u{1c81}' => out.push('\u{434}'),
            '\u{1c82}' => out.push('\u{43e}'),
            '\u{1c83}' => out.push('\u{441}'),
            '\u{1c84}' => out.push('\u{442}'),
            '\u{1c85}' => out.push('\u{442}'),
            '\u{1c86}' => out.push('\u{44a}'),
            '\u{1c87}' => out.push('\u{463}'),
            '\u{1c88}' => out.push('\u{a64b}'),
            '\u{1e96}' => out.push_str("\u{68}\u{331}"),
            '\u{1e97}' => out.push_str("\u{74}\u{308}"),
            '\u{1e98}' => out.push_str("\u{77}\u{30a}"),
            '\u{1e99}' => out.push_str("\u{79}\u{30a}"),
            '\u{1e9a}' => out.push_str("\u{61}\u{2be}"),
            '\u{1e9b}' => out.push('\u{1e61}'),
            '\u{1e9e}' => out.push_str("\u{73}\u{73}"),
            '\u{1f50}' => out.push_str("\u{3c5}\u{313}"),
            '\u{1f52}' => out.push_str("\u{3c5}\u{313}\u{300}"),
            '\u{1f54}' => out.push_str("\u{3c5}\u{313}\u{301}"),
            '\u{1f56}' => out.push_str("\u{3c5}\u{313}\u{342}"),
            '\u{1f80}' => out.push_str("\u{1f00}\u{3b9}"),
            '\u{1f81}' => out.push_str("\u{1f01}\u{3b9}"),
            '\u{1f82}' => out.push_str("\u{1f02}\u{3b9}"),
            '\u{1f83}' => out.push_str("\u{1f03}\u{3b9}"),
            '\u{1f84}' => out.push_str("\u{1f04}\u{3b9}"),
            '\u{1f85}' => out.push_str("\u{1f05}\u{3b9}"),
            '\u{1f86}' => out.push_str("\u{1f06}\u{3b9}"),
            '\u{1f87}' => out.push_str("\u{1f07}\u{3b9}"),
            '\u{1f88}' => out.push_str("\u{1f00}\u{3b9}"),
            '\u{1f89}' => out.push_str("\u{1f01}\u{3b9}"),
            '\u{1f8a}' => out.push_str("\u{1f02}\u{3b9}"),
            '\u{1f8b}' => out.push_str("\u{1f03}\u{3b9}"),
            '\u{1f8c}' => out.push_str("\u{1f04}\u{3b9}"),
            '\u{1f8d}' => out.push_str("\u{1f05}\u{3b9}"),
            '\u{1f8e}' => out.push_str("\u{1f06}\u{3b9}"),
            '\u{1f8f}' => out.push_str("\u{1f07}\u{3b9}"),
            '\u{1f90}' => out.push_str("\u{1f20}\u{3b9}"),
            '\u{1f91}' => out.push_str("\u{1f21}\u{3b9}"),
            '\u{1f92}' => out.push_str("\u{1f22}\u{3b9}"),
            '\u{1f93}' => out.push_str("\u{1f23}\u{3b9}"),
            '\u{1f94}' => out.push_str("\u{1f24}\u{3b9}"),
            '\u{1f95}' => out.push_str("\u{1f25}\u{3b9}"),
            '\u{1f96}' => out.push_str("\u{1f26}\u{3b9}"),
            '\u{1f97}' => out.push_str("\u{1f27}\u{3b9}"),
            '\u{1f98}' => out.push_str("\u{1f20}\u{3b9}"),
            '\u{1f99}' => out.push_str("\u{1f21}\u{3b9}"),
            '\u{1f9a}' => out.push_str("\u{1f22}\u{3b9}"),
            '\u{1f9b}' => out.push_str("\u{1f23}\u{3b9}"),
            '\u{1f9c}' => out.push_str("\u{1f24}\u{3b9}"),
            '\u{1f9d}' => out.push_str("\u{1f25}\u{3b9}"),
            '\u{1f9e}' => out.push_str("\u{1f26}\u{3b9}"),
            '\u{1f9f}' => out.push_str("\u{1f27}\u{3b9}"),
            '\u{1fa0}' => out.push_str("\u{1f60}\u{3b9}"),
            '\u{1fa1}' => out.push_str("\u{1f61}\u{3b9}"),
            '\u{1fa2}' => out.push_str("\u{1f62}\u{3b9}"),
            '\u{1fa3}' => out.push_str("\u{1f63}\u{3b9}"),
            '\u{1fa4}' => out.push_str("\u{1f64}\u{3b9}"),
            '\u{1fa5}' => out.push_str("\u{1f65}\u{3b9}"),
            '\u{1fa6}' => out.push_str("\u{1f66}\u{3b9}"),
            '\u{1fa7}' => out.push_str("\u{1f67}\u{3b9}"),
            '\u{1fa8}' => out.push_str("\u{1f60}\u{3b9}"),
            '\u{1fa9}' => out.push_str("\u{1f61}\u{3b9}"),
            '\u{1faa}' => out.push_str("\u{1f62}\u{3b9}"),
            '\u{1fab}' => out.push_str("\u{1f63}\u{3b9}"),
            '\u{1fac}' => out.push_str("\u{1f64}\u{3b9}"),
            '\u{1fad}' => out.push_str("\u{1f65}\u{3b9}"),
            '\u{1fae}' => out.push_str("\u{1f66}\u{3b9}"),
            '\u{1faf}' => out.push_str("\u{1f67}\u{3b9}"),
            '\u{1fb2}' => out.push_str("\u{1f70}\u{3b9}"),
            '\u{1fb3}' => out.push_str("\u{3b1}\u{3b9}"),
            '\u{1fb4}' => out.push_str("\u{3ac}\u{3b9}"),
            '\u{1fb6}' => out.push_str("\u{3b1}\u{342}"),
            '\u{1fb7}' => out.push_str("\u{3b1}\u{342}\u{3b9}"),
            '\u{1fbc}' => out.push_str("\u{3b1}\u{3b9}"),
            '\u{1fbe}' => out.push('\u{3b9}'),
            '\u{1fc2}' => out.push_str("\u{1f74}\u{3b9}"),
            '\u{1fc3}' => out.push_str("\u{3b7}\u{3b9}"),
            '\u{1fc4}' => out.push_str("\u{3ae}\u{3b9}"),
            '\u{1fc6}' => out.push_str("\u{3b7}\u{342}"),
            '\u{1fc7}' => out.push_str("\u{3b7}\u{342}\u{3b9}"),
            '\u{1fcc}' => out.push_str("\u{3b7}\u{3b9}"),
            '\u{1fd2}' => out.push_str("\u{3b9}\u{308}\u{300}"),
            '\u{1fd3}' => out.push_str("\u{3b9}\u{308}\u{301}"),
            '\u{1fd6}' => out.push_str("\u{3b9}\u{342}"),
            '\u{1fd7}' => out.push_str("\u{3b9}\u{308}\u{342}"),
            '\u{1fe2}' => out.push_str("\u{3c5}\u{308}\u{300}"),
            '\u{1fe3}' => out.push_str("\u{3c5}\u{308}\u{301}"),
            '\u{1fe4}' => out.push_str("\u{3c1}\u{313}"),
            '\u{1fe6}' => out.push_str("\u{3c5}\u{342}"),
            '\u{1fe7}' => out.push_str("\u{3c5}\u{308}\u{342}"),
            '\u{1ff2}' => out.push_str("\u{1f7c}\u{3b9}"),
            '\u{1ff3}' => out.push_str("\u{3c9}\u{3b9}"),
            '\u{1ff4}' => out.push_str("\u{3ce}\u{3b9}"),
            '\u{1ff6}' => out.push_str("\u{3c9}\u{342}"),
            '\u{1ff7}' => out.push_str("\u{3c9}\u{342}\u{3b9}"),
            '\u{1ffc}' => out.push_str("\u{3c9}\u{3b9}"),
            '\u{ab70}' => out.push('\u{13a0}'),
            '\u{ab71}' => out.push('\u{13a1}'),
            '\u{ab72}' => out.push('\u{13a2}'),
            '\u{ab73}' => out.push('\u{13a3}'),
            '\u{ab74}' => out.push('\u{13a4}'),
            '\u{ab75}' => out.push('\u{13a5}'),
            '\u{ab76}' => out.push('\u{13a6}'),
            '\u{ab77}' => out.push('\u{13a7}'),
            '\u{ab78}' => out.push('\u{13a8}'),
            '\u{ab79}' => out.push('\u{13a9}'),
            '\u{ab7a}' => out.push('\u{13aa}'),
            '\u{ab7b}' => out.push('\u{13ab}'),
            '\u{ab7c}' => out.push('\u{13ac}'),
            '\u{ab7d}' => out.push('\u{13ad}'),
            '\u{ab7e}' => out.push('\u{13ae}'),
            '\u{ab7f}' => out.push('\u{13af}'),
            '\u{ab80}' => out.push('\u{13b0}'),
            '\u{ab81}' => out.push('\u{13b1}'),
            '\u{ab82}' => out.push('\u{13b2}'),
            '\u{ab83}' => out.push('\u{13b3}'),
            '\u{ab84}' => out.push('\u{13b4}'),
            '\u{ab85}' => out.push('\u{13b5}'),
            '\u{ab86}' => out.push('\u{13b6}'),
            '\u{ab87}' => out.push('\u{13b7}'),
            '\u{ab88}' => out.push('\u{13b8}'),
            '\u{ab89}' => out.push('\u{13b9}'),
            '\u{ab8a}' => out.push('\u{13ba}'),
            '\u{ab8b}' => out.push('\u{13bb}'),
            '\u{ab8c}' => out.push('\u{13bc}'),
            '\u{ab8d}' => out.push('\u{13bd}'),
            '\u{ab8e}' => out.push('\u{13be}'),
            '\u{ab8f}' => out.push('\u{13bf}'),
            '\u{ab90}' => out.push('\u{13c0}'),
            '\u{ab91}' => out.push('\u{13c1}'),
            '\u{ab92}' => out.push('\u{13c2}'),
            '\u{ab93}' => out.push('\u{13c3}'),
            '\u{ab94}' => out.push('\u{13c4}'),
            '\u{ab95}' => out.push('\u{13c5}'),
            '\u{ab96}' => out.push('\u{13c6}'),
            '\u{ab97}' => out.push('\u{13c7}'),
            '\u{ab98}' => out.push('\u{13c8}'),
            '\u{ab99}' => out.push('\u{13c9}'),
            '\u{ab9a}' => out.push('\u{13ca}'),
            '\u{ab9b}' => out.push('\u{13cb}'),
            '\u{ab9c}' => out.push('\u{13cc}'),
            '\u{ab9d}' => out.push('\u{13cd}'),
            '\u{ab9e}' => out.push('\u{13ce}'),
            '\u{ab9f}' => out.push('\u{13cf}'),
            '\u{aba0}' => out.push('\u{13d0}'),
            '\u{aba1}' => out.push('\u{13d1}'),
            '\u{aba2}' => out.push('\u{13d2}'),
            '\u{aba3}' => out.push('\u{13d3}'),
            '\u{aba4}' => out.push('\u{13d4}'),
            '\u{aba5}' => out.push('\u{13d5}'),
            '\u{aba6}' => out.push('\u{13d6}'),
            '\u{aba7}' => out.push('\u{13d7}'),
            '\u{aba8}' => out.push('\u{13d8}'),
            '\u{aba9}' => out.push('\u{13d9}'),
            '\u{abaa}' => out.push('\u{13da}'),
            '\u{abab}' => out.push('\u{13db}'),
            '\u{abac}' => out.push('\u{13dc}'),
            '\u{abad}' => out.push('\u{13dd}'),
            '\u{abae}' => out.push('\u{13de}'),
            '\u{abaf}' => out.push('\u{13df}'),
            '\u{abb0}' => out.push('\u{13e0}'),
            '\u{abb1}' => out.push('\u{13e1}'),
            '\u{abb2}' => out.push('\u{13e2}'),
            '\u{abb3}' => out.push('\u{13e3}'),
            '\u{abb4}' => out.push('\u{13e4}'),
            '\u{abb5}' => out.push('\u{13e5}'),
            '\u{abb6}' => out.push('\u{13e6}'),
            '\u{abb7}' => out.push('\u{13e7}'),
            '\u{abb8}' => out.push('\u{13e8}'),
            '\u{abb9}' => out.push('\u{13e9}'),
            '\u{abba}' => out.push('\u{13ea}'),
            '\u{abbb}' => out.push('\u{13eb}'),
            '\u{abbc}' => out.push('\u{13ec}'),
            '\u{abbd}' => out.push('\u{13ed}'),
            '\u{abbe}' => out.push('\u{13ee}'),
            '\u{abbf}' => out.push('\u{13ef}'),
            '\u{fb00}' => out.push_str("\u{66}\u{66}"),
            '\u{fb01}' => out.push_str("\u{66}\u{69}"),
            '\u{fb02}' => out.push_str("\u{66}\u{6c}"),
            '\u{fb03}' => out.push_str("\u{66}\u{66}\u{69}"),
            '\u{fb04}' => out.push_str("\u{66}\u{66}\u{6c}"),
            '\u{fb05}' => out.push_str("\u{73}\u{74}"),
            '\u{fb06}' => out.push_str("\u{73}\u{74}"),
            '\u{fb13}' => out.push_str("\u{574}\u{576}"),
            '\u{fb14}' => out.push_str("\u{574}\u{565}"),
            '\u{fb15}' => out.push_str("\u{574}\u{56b}"),
            '\u{fb16}' => out.push_str("\u{57e}\u{576}"),
            '\u{fb17}' => out.push_str("\u{574}\u{56d}"),
            c => out.extend(c.to_lowercase()),
        }
    }
    out
}

/// Indices of `names` containing `query` case-insensitively; all indices when `query` is blank.
/// Preserves the input order so layer tree order survives filtering.
pub fn filter_layer_indices(names: &[&str], query: &str) -> Vec<u64> {
    let q = casefold_str(query.trim());
    if q.is_empty() {
        return (0..names.len() as u64).collect();
    }
    let mut out = Vec::new();
    for (i, &name) in names.iter().enumerate() {
        if casefold_str(name).contains(&q) {
            out.push(i as u64);
        }
    }
    out
}

/// Map a direct click on `(row_index, column_index)` to a host action.
pub fn click_action(row_index: i64, column_index: i64, row_count: i64, column_count: i64) -> u32 {
    if row_index < 0 || row_index >= row_count || column_index < 0 || column_index >= column_count {
        return ACTION_NONE;
    }
    match column_index {
        COL_NAME | COL_CURRENT => ACTION_SET_CURRENT,
        COL_COLOR => ACTION_PICK_COLOR,
        COL_ON => ACTION_TOGGLE_VISIBLE,
        COL_LOCK => ACTION_TOGGLE_LOCKED,
        COL_MENU => ACTION_OPEN_MENU,
        _ => ACTION_NONE,
    }
}

/// Handle a left PRESS on a layer row, including double-click detection on the Name cell.
#[allow(clippy::too_many_arguments)]
pub fn press_step(
    row_index: i64,
    column_index: i64,
    row_count: i64,
    column_count: i64,
    now: f64,
    last_click_time: f64,
    last_click_row: i64,
    double_click_seconds: f64,
    is_editing: bool,
) -> PressOutcome {
    let flags = if is_editing {
        PRESS_FLAG_COMMIT_RENAME_FIRST
    } else {
        0
    };
    let name_col = column_index == COL_NAME && column_index < column_count;
    if name_col && row_index >= 0 && row_index < row_count {
        if last_click_row == row_index && (now - last_click_time) <= double_click_seconds {
            return PressOutcome {
                action: ACTION_BEGIN_RENAME,
                flags,
                new_last_click_time: 0.0,
                new_last_click_row: -1,
            };
        }
        return PressOutcome {
            action: click_action(row_index, column_index, row_count, column_count),
            flags,
            new_last_click_time: now,
            new_last_click_row: row_index,
        };
    }
    PressOutcome {
        action: click_action(row_index, column_index, row_count, column_count),
        flags,
        new_last_click_time: 0.0,
        new_last_click_row: -1,
    }
}

/// Route a key event while a layer name is being edited in place.
pub fn rename_key_step(is_editing: bool, key_kind: u32, shift: bool) -> KeyOutcome {
    if !is_editing {
        return KeyOutcome {
            action: KEY_ACTION_UNHANDLED,
            flags: 0,
        };
    }
    let select_flag = if shift { KEY_FLAG_SELECT } else { 0 };
    match key_kind {
        KEY_ENTER => KeyOutcome {
            action: KEY_ACTION_COMMIT,
            flags: KEY_FLAG_REDRAW,
        },
        KEY_TAB | KEY_INSERT => KeyOutcome {
            action: KEY_ACTION_COMMIT_AND_NEW,
            flags: KEY_FLAG_REDRAW,
        },
        KEY_ESC => KeyOutcome {
            action: KEY_ACTION_CANCEL,
            flags: KEY_FLAG_REDRAW,
        },
        KEY_BACK => KeyOutcome {
            action: KEY_ACTION_BACKSPACE,
            flags: KEY_FLAG_REDRAW,
        },
        KEY_DELETE => KeyOutcome {
            action: KEY_ACTION_DELETE,
            flags: KEY_FLAG_REDRAW,
        },
        KEY_SELECT_ALL => KeyOutcome {
            action: KEY_ACTION_SELECT_ALL,
            flags: KEY_FLAG_REDRAW,
        },
        KEY_LEFT => KeyOutcome {
            action: KEY_ACTION_MOVE_LEFT,
            flags: select_flag | KEY_FLAG_REDRAW,
        },
        KEY_RIGHT => KeyOutcome {
            action: KEY_ACTION_MOVE_RIGHT,
            flags: select_flag | KEY_FLAG_REDRAW,
        },
        KEY_HOME => KeyOutcome {
            action: KEY_ACTION_HOME,
            flags: select_flag | KEY_FLAG_REDRAW,
        },
        KEY_END => KeyOutcome {
            action: KEY_ACTION_END,
            flags: select_flag | KEY_FLAG_REDRAW,
        },
        KEY_CHAR | KEY_PASTE => KeyOutcome {
            action: KEY_ACTION_INSERT,
            flags: KEY_FLAG_REDRAW,
        },
        _ => KeyOutcome {
            action: KEY_ACTION_NOOP_HANDLED,
            flags: KEY_FLAG_REDRAW,
        },
    }
}

/// Route a key event while the Layers search field has keyboard focus.
pub fn search_key_step(is_focused: bool, key_kind: u32, shift: bool) -> KeyOutcome {
    if !is_focused {
        return KeyOutcome {
            action: KEY_ACTION_UNHANDLED,
            flags: 0,
        };
    }
    let select_flag = if shift { KEY_FLAG_SELECT } else { 0 };
    match key_kind {
        KEY_ENTER => KeyOutcome {
            action: KEY_ACTION_BLUR,
            flags: KEY_FLAG_REDRAW,
        },
        KEY_ESC => KeyOutcome {
            action: KEY_ACTION_CLEAR_AND_BLUR,
            flags: KEY_FLAG_REDRAW,
        },
        KEY_BACK => KeyOutcome {
            action: KEY_ACTION_BACKSPACE,
            flags: KEY_FLAG_REDRAW,
        },
        KEY_DELETE => KeyOutcome {
            action: KEY_ACTION_DELETE,
            flags: KEY_FLAG_REDRAW,
        },
        KEY_SELECT_ALL => KeyOutcome {
            action: KEY_ACTION_SELECT_ALL,
            flags: KEY_FLAG_REDRAW,
        },
        KEY_LEFT => KeyOutcome {
            action: KEY_ACTION_MOVE_LEFT,
            flags: select_flag | KEY_FLAG_REDRAW,
        },
        KEY_RIGHT => KeyOutcome {
            action: KEY_ACTION_MOVE_RIGHT,
            flags: select_flag | KEY_FLAG_REDRAW,
        },
        KEY_HOME => KeyOutcome {
            action: KEY_ACTION_HOME,
            flags: select_flag | KEY_FLAG_REDRAW,
        },
        KEY_END => KeyOutcome {
            action: KEY_ACTION_END,
            flags: select_flag | KEY_FLAG_REDRAW,
        },
        KEY_CHAR | KEY_PASTE => KeyOutcome {
            action: KEY_ACTION_INSERT,
            flags: KEY_FLAG_REDRAW,
        },
        _ => KeyOutcome {
            action: KEY_ACTION_NOOP_HANDLED,
            flags: KEY_FLAG_REDRAW,
        },
    }
}

/// Advance bounded scroll offset by 3 rows in `direction`.
pub fn scroll_step(offset: f64, max_offset: f64, direction: f64, row_h: f64) -> f64 {
    let clamped_max = max_offset.max(0.0);
    (offset + direction * row_h * 3.0).max(0.0).min(clamped_max)
}
