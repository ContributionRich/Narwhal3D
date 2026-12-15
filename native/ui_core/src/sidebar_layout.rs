//! Left tool palette layout and hit tests (A4): the favourites grid, the
//! linked-category flyout corner, the floating flyout toolbar and the hover
//! tooltip boxes.
//!
//! Coordinates are window pixels with a bottom-left origin (y increases UP).
//! Boxes are `[x0, y0, x1, y1]`; cells are `(index, box)` and hit tests are
//! half-open (`x0 <= x < x1`). The host passes every metric explicitly, so the
//! drawing constants stay in one host table and this module owns only the
//! decisions. OURS: the layout rules are the application's own design, ported
//! unchanged from the retired `narwhal3d/toolbars.py` functions.

pub type Rect = [f64; 4];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub index: i64,
    pub rect: Rect,
}

fn contains(rect: &Rect, x: f64, y: f64) -> bool {
    rect[0] <= x && x < rect[2] && rect[1] <= y && y < rect[3]
}

/// Index of the first half-open cell containing the point.
pub fn hit_cells(x: f64, y: f64, cells: &[Cell]) -> Option<i64> {
    cells
        .iter()
        .find(|c| contains(&c.rect, x, y))
        .map(|c| c.index)
}

/// Fixed-size columns that fit `width`, at least one.
pub fn sidebar_columns(width: f64, cell: f64) -> i64 {
    if cell <= 0.0 {
        return 1;
    }
    ((width.max(0.0) / cell).floor() as i64).max(1)
}

/// Left edge that centres a `columns`-wide grid in `width`.
pub fn sidebar_grid_x(width: f64, columns: i64, cell: f64) -> f64 {
    ((width - columns.max(1) as f64 * cell) * 0.5).max(0.0)
}

pub fn sidebar_rows(n_buttons: i64, columns: i64) -> i64 {
    if n_buttons <= 0 || columns <= 0 {
        return 0;
    }
    (n_buttons + columns - 1) / columns
}

pub fn sidebar_height(n_buttons: i64, columns: i64, cell: f64) -> f64 {
    sidebar_rows(n_buttons, columns) as f64 * cell
}

/// Indexed boxes filled left to right, then downward from `y_top`.
pub fn sidebar_cells(n_buttons: i64, x0: f64, y_top: f64, columns: i64, cell: f64) -> Vec<Cell> {
    (0..n_buttons.max(0))
        .map(|index| {
            let column = index % columns;
            let row = index / columns;
            let cx = x0 + column as f64 * cell;
            let cy = y_top - (row + 1) as f64 * cell;
            Cell {
                index,
                rect: [cx, cy, cx + cell, cy + cell],
            }
        })
        .collect()
}

/// Bottom-right hit box of a linked-category marker inside `cell`.
pub fn sidebar_flyout_box(cell: &Rect, pad: f64, mark: f64, hot: f64) -> Rect {
    let (pad, mark, hot) = (pad.max(0.0), mark.max(0.0), hot.max(0.0));
    let size = (mark + pad * 2.0)
        .max(hot)
        .min(cell[2] - cell[0])
        .min(cell[3] - cell[1]);
    [cell[2] - size, cell[1], cell[2], cell[1] + size]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Command,
    Flyout,
}

/// `(button index, part)` under a point. `links[i]` says whether button `i`
/// opens a linked category (and so has a flyout corner).
pub fn sidebar_action_at(
    x: f64,
    y: f64,
    cells: &[Cell],
    links: &[bool],
    pad: f64,
    mark: f64,
    hot: f64,
) -> Option<(i64, Part)> {
    let index = hit_cells(x, y, cells)?;
    if index < 0 || index as usize >= links.len() {
        return None;
    }
    if links[index as usize] {
        if let Some(cell) = cells.iter().find(|c| c.index == index) {
            if contains(&sidebar_flyout_box(&cell.rect, pad, mark, hot), x, y) {
                return Some((index, Part::Flyout));
            }
        }
    }
    Some((index, Part::Command))
}

/// Pointer-anchored tooltip box, clamped to the window; `None` without lines.
/// MEASURED (HTMLv7): +14px right/down, 8px/4px padding, 1px border, 12px font
/// at 1.3 line height; only these CSS metrics scale.
pub fn tooltip_box_at(
    pointer: Option<[f64; 2]>,
    widths: &[f64],
    linecount: i64,
    window: [f64; 2],
    scale: f64,
) -> Option<Rect> {
    let pointer = pointer?;
    if linecount <= 0 {
        return None;
    }
    let scale = scale.max(0.0);
    let (ww, wh) = (window[0].max(0.0), window[1].max(0.0));
    let widest = widths.iter().copied().fold(0.0_f64, f64::max);
    let width = ww.min(widest + 18.0 * scale);
    let height = wh.min((15.6 * linecount as f64 + 10.0) * scale);
    let x0 = (pointer[0] + 14.0 * scale).max(0.0).min(ww - width);
    let y0 = (pointer[1] - 14.0 * scale - height)
        .max(0.0)
        .min(wh - height);
    Some([x0, y0, x0 + width, y0 + height])
}

/// Compact one-line tooltip beside `cell`, flipped left when it would leave the
/// window, vertically centred on the cell and clamped.
pub fn sidebar_tooltip_layout(
    cell: &Rect,
    text_width: f64,
    window: [f64; 2],
    gap: f64,
    pad: f64,
    line_height: f64,
) -> Rect {
    let (gap, pad, line_height) = (gap.max(0.0), pad.max(0.0), line_height.max(1.0));
    let (ww, wh) = (window[0].max(0.0), window[1].max(0.0));
    let width = (text_width.max(1.0) + pad * 2.0).min(ww);
    let height = (line_height + pad * 2.0).min(wh);
    let mut x0 = cell[2] + gap;
    if x0 + width > ww {
        x0 = (cell[0] - gap - width).max(0.0);
    }
    let centre = (cell[1] + cell[3]) * 0.5;
    let y0 = (centre - height * 0.5).max(0.0).min((wh - height).max(0.0));
    [x0, y0, x0 + width, y0 + height]
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlyoutMetrics {
    pub columns: i64,
    pub cell: f64,
    pub gap: f64,
    pub margin: f64,
    pub title_h: f64,
    pub overlap: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FlyoutLayout {
    pub panel: Rect,
    pub title: Rect,
    pub cells: Vec<Cell>,
}

/// The floating icon toolbar for `count` drawable buttons, anchored at the
/// sidebar cell and kept inside the window.
pub fn flyout_popup_layout(
    anchor: [f64; 2],
    count: i64,
    window: [f64; 2],
    m: FlyoutMetrics,
) -> FlyoutLayout {
    let columns = m.columns.max(1);
    let cell = m.cell.max(1.0);
    let count = count.max(0);
    let rows = if count > 0 {
        (count + columns - 1) / columns
    } else {
        0
    };
    let panel_w = m.margin * 2.0 + columns as f64 * cell + (columns - 1) as f64 * m.gap;
    let panel_h =
        m.title_h + m.margin * 2.0 + rows as f64 * cell + (rows - 1).max(0) as f64 * m.gap;
    let max_x = (window[0] - panel_w).max(0.0);
    let max_top = panel_h.max(window[1]);
    let x0 = (anchor[0] - m.overlap).max(0.0).min(max_x);
    let top = anchor[1].max(panel_h).min(max_top);
    let panel = [x0, top - panel_h, x0 + panel_w, top];
    let title = [x0, top - m.title_h, x0 + panel_w, top];
    let grid_top = title[1] - m.margin;
    let cells = (0..count)
        .map(|index| {
            let cx0 = x0 + m.margin + (index % columns) as f64 * (cell + m.gap);
            let cy1 = grid_top - (index / columns) as f64 * (cell + m.gap);
            Cell {
                index,
                rect: [cx0, cy1 - cell, cx0 + cell, cy1],
            }
        })
        .collect();
    FlyoutLayout {
        panel,
        title,
        cells,
    }
}
