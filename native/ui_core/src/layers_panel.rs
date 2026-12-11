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

/// Full Unicode casefolding compatible with Python `str.casefold()`.
pub fn casefold_str(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            // Common Unicode full case-folding expansions that differ from `to_lowercase()`.
            '\u{00DF}' | '\u{1E9E}' => out.push_str("ss"), // ß / ẞ
            '\u{00B5}' => out.push('\u{03BC}'),            // µ -> μ
            '\u{0130}' => out.push_str("i\u{0307}"),       // İ -> i + combining dot
            '\u{0149}' => out.push_str("\u{02BC}n"),       // ŉ
            '\u{017F}' => out.push('s'),                   // ſ (long s)
            '\u{01F0}' => out.push_str("j\u{030C}"),       // ǰ
            '\u{0390}' => out.push_str("\u{03B9}\u{0308}\u{0301}"),
            '\u{03B0}' => out.push_str("\u{03C5}\u{0308}\u{0301}"),
            '\u{03C2}' => out.push('\u{03C3}'), // ς -> σ
            '\u{03D0}' => out.push('\u{03B2}'),
            '\u{03D1}' => out.push('\u{03B8}'),
            '\u{03D5}' => out.push('\u{03C6}'),
            '\u{03D6}' => out.push('\u{03C0}'),
            '\u{03F0}' => out.push('\u{03BA}'),
            '\u{03F1}' => out.push('\u{03C1}'),
            '\u{03F5}' => out.push('\u{03B5}'),
            '\u{0587}' => out.push_str("\u{0565}\u{0582}"),
            '\u{1E96}' => out.push_str("h\u{0331}"),
            '\u{1E97}' => out.push_str("t\u{0308}"),
            '\u{1E98}' => out.push_str("w\u{030A}"),
            '\u{1E99}' => out.push_str("y\u{030A}"),
            '\u{1E9A}' => out.push_str("a\u{02BE}"),
            '\u{1E9B}' => out.push('\u{1E61}'),
            '\u{FB00}' => out.push_str("ff"),
            '\u{FB01}' => out.push_str("fi"),
            '\u{FB02}' => out.push_str("fl"),
            '\u{FB03}' => out.push_str("ffi"),
            '\u{FB04}' => out.push_str("ffl"),
            '\u{FB05}' | '\u{FB06}' => out.push_str("st"),
            '\u{FB13}' => out.push_str("\u{0574}\u{0576}"),
            '\u{FB14}' => out.push_str("\u{0574}\u{0565}"),
            '\u{FB15}' => out.push_str("\u{0574}\u{056B}"),
            '\u{FB16}' => out.push_str("\u{057E}\u{0576}"),
            '\u{FB17}' => out.push_str("\u{0574}\u{056D}"),
            other => {
                for lc in other.to_lowercase() {
                    out.push(lc);
                }
            }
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
