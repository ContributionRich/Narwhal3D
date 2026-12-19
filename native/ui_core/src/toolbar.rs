//! Pure Rust toolbar tab-row, scroll-layout, hit-testing, and button presentation engine (#371).
//!
//! Computes immutable revisioned draw/hit snapshots shared by rendering and hit testing,
//! plus stateless button presentation, macro/activation extraction, and category metadata.
//! No host UI/GPU/font ownership.

use crate::content;
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[cfg(test)]
pub const TAB_ROW_H: f64 = 18.0;
#[cfg(test)]
pub const TAB_PAD_X: f64 = 10.0;
pub const CONTEXT_COLUMNS: usize = 3;
pub const CONTEXT_MIN_CELL: f64 = 26.0;
#[cfg(test)]
pub const SIDEBAR_PAD: f64 = 2.0;
#[cfg(test)]
pub const SIDEBAR_MARK: f64 = 5.0;
#[cfg(test)]
pub const SIDEBAR_FLYOUT_HOT: f64 = 12.0;
pub const MAX_ITEMS: usize = 65536;
pub const MAX_QUERY_BYTES: usize = 8 * 1024 * 1024;

pub const HIT_NONE: u32 = 0;
pub const HIT_CELL: u32 = 1;
pub const HIT_FLYOUT: u32 = 2;

pub const HIT_FLAG_TAB_ROW: u32 = 1 << 0;
pub const HIT_FLAG_CHECK_FLYOUT: u32 = 1 << 1;
pub const HIT_FLAG_MASK: u32 = HIT_FLAG_TAB_ROW | HIT_FLAG_CHECK_FLYOUT;

pub type Rect = [f64; 4];

pub const CATEGORY_ICONS: &[(&str, &str)] = &[
    ("Standard", "narwhal-box.png"),
    ("CPlanes", "narwhal-cplane.png"),
    ("Set View", "narwhal-rotateview.png"),
    ("Display", "narwhal-viewport_shaded.png"),
    ("Select", "narwhal-selall.png"),
    ("Viewport Layout", "narwhal-4view.png"),
    ("Visibility", "narwhal-hide.png"),
    ("Transform", "narwhal-move.png"),
    ("Curve Tools", "narwhal-fillet.png"),
    ("Surface Tools", "narwhal-loft.png"),
    ("Solid Tools", "narwhal-booleanunion.png"),
    ("SubD Tools", "narwhal-removecrease.png"),
    ("Mesh Tools", "narwhal-meshrepair.png"),
    ("Render", "narwhal-render.png"),
    ("Drafting", "narwhal-dim.png"),
];

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ToolbarCellInput {
    pub index: u64,
    pub rect: Rect,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ToolbarCell {
    pub index: u64,
    pub rect: Rect,
    pub hit_rect: Rect,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ToolbarHit {
    pub kind: u32,
    pub reserved: u32,
    pub index: i64,
    pub rect: Rect,
    pub hit_rect: Rect,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScrollIndicator {
    pub track: Rect,
    pub thumb: Rect,
    pub travel: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolbarSnapshot {
    pub revision: u64,
    pub total: u64,
    pub hidden: u64,
    pub offset: f64,
    pub max_offset: f64,
    pub content_extent: f64,
    pub x_offset: f64,
    pub max_x_offset: f64,
    pub content_width: f64,
    pub viewport: Rect,
    pub row_top: f64,
    pub row_h: f64,
    pub cells: Vec<ToolbarCell>,
}

fn rect_finite(rect: Rect) -> bool {
    rect.iter().all(|v| v.is_finite())
}

/// Return `(clamped_offset, max_offset)` in pixels, clamping stale resize/filter state.
pub fn bounded_scroll_offset(offset: f64, content_extent: f64, viewport_extent: f64) -> (f64, f64) {
    let maximum = (content_extent - viewport_extent.max(0.0)).max(0.0);
    let clamped = offset.max(0.0).min(maximum);
    (clamped, maximum)
}

/// Record visible indexed draw boxes and their half-open hit intersections.
/// Degenerate or reversed viewports produce no visible or hittable cells.
pub fn clip_cells(viewport: Rect, raw: &[ToolbarCellInput]) -> Vec<ToolbarCell> {
    let [vx0, vy0, vx1, vy1] = viewport;
    let mut out = Vec::new();
    for item in raw {
        let [x0, y0, x1, y1] = item.rect;
        let cx0 = vx0.max(x0);
        let cy0 = vy0.max(y0);
        let cx1 = vx1.min(x1);
        let cy1 = vy1.min(y1);
        if cx0 < cx1 && cy0 < cy1 {
            out.push(ToolbarCell {
                index: item.index,
                rect: item.rect,
                hit_rect: [cx0, cy0, cx1, cy1],
            });
        }
    }
    out
}

pub fn build_category_scroll_snapshot(
    revision: u64,
    count: usize,
    viewport: Rect,
    offset: f64,
    button_w: f64,
    gap: f64,
    pad: f64,
) -> Result<ToolbarSnapshot, u32> {
    if count > MAX_ITEMS {
        return Err(3);
    }
    if !rect_finite(viewport)
        || !offset.is_finite()
        || !button_w.is_finite()
        || !gap.is_finite()
        || !pad.is_finite()
        || button_w <= 0.0
        || gap < 0.0
        || pad < 0.0
    {
        return Err(1);
    }
    let [vx0, vy0, vx1, vy1] = viewport;
    let extent = if count > 0 {
        2.0 * pad + (count as f64) * button_w + ((count - 1) as f64) * gap
    } else {
        0.0
    };
    let (clamped_offset, max_offset) = bounded_scroll_offset(offset, extent, vx1 - vx0);
    let mut raw = Vec::with_capacity(count);
    let step = button_w + gap;
    for i in 0..count {
        let left = vx0 + pad + (i as f64) * step - clamped_offset;
        raw.push(ToolbarCellInput {
            index: i as u64,
            rect: [left, vy0 + pad, left + button_w, vy1 - pad],
        });
    }
    let cells = clip_cells(viewport, &raw);
    let hidden = count.saturating_sub(cells.len()) as u64;
    Ok(ToolbarSnapshot {
        revision,
        total: count as u64,
        hidden,
        offset: clamped_offset,
        max_offset,
        content_extent: extent,
        x_offset: 0.0,
        max_x_offset: 0.0,
        content_width: extent,
        viewport,
        row_top: vy1,
        row_h: (vy1 - vy0).max(0.0),
        cells,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn build_context_scroll_snapshot(
    revision: u64,
    count: usize,
    viewport: Rect,
    offset: f64,
    cell: f64,
    columns: usize,
    gap: f64,
    pad: f64,
    x_offset: f64,
) -> Result<ToolbarSnapshot, u32> {
    if count > MAX_ITEMS {
        return Err(3);
    }
    if !rect_finite(viewport)
        || !offset.is_finite()
        || !cell.is_finite()
        || !gap.is_finite()
        || !pad.is_finite()
        || !x_offset.is_finite()
        || cell <= 0.0
        || columns < 1
        || gap < 0.0
        || pad < 0.0
    {
        return Err(1);
    }
    let rows = if count > 0 {
        count.div_ceil(columns)
    } else {
        0
    };
    let extent = if count > 0 {
        2.0 * pad + (rows as f64) * cell + (rows.saturating_sub(1) as f64) * gap
    } else {
        0.0
    };
    let width = if count > 0 {
        2.0 * pad + (columns as f64) * cell + ((columns - 1) as f64) * gap
    } else {
        0.0
    };
    let [vx0, vy0, vx1, vy1] = viewport;
    let (clamped_offset, max_offset) = bounded_scroll_offset(offset, extent, vy1 - vy0);
    let (clamped_x, max_x) = bounded_scroll_offset(x_offset, width, vx1 - vx0);
    let mut raw = Vec::with_capacity(count);
    let step = cell + gap;
    for i in 0..count {
        let col = i % columns;
        let row = i / columns;
        let left = vx0 + pad + (col as f64) * step - clamped_x;
        let top = vy1 - pad - (row as f64) * step + clamped_offset;
        raw.push(ToolbarCellInput {
            index: i as u64,
            rect: [left, top - cell, left + cell, top],
        });
    }
    let cells = clip_cells(viewport, &raw);
    let hidden = count.saturating_sub(cells.len()) as u64;
    Ok(ToolbarSnapshot {
        revision,
        total: count as u64,
        hidden,
        offset: clamped_offset,
        max_offset,
        content_extent: extent,
        x_offset: clamped_x,
        max_x_offset: max_x,
        content_width: width,
        viewport,
        row_top: vy1,
        row_h: (vy1 - vy0).max(0.0),
        cells,
    })
}

pub fn build_tab_row_snapshot(
    revision: u64,
    widths: &[f64],
    width: f64,
    pad_x: f64,
    row_top: f64,
    row_h: f64,
) -> Result<ToolbarSnapshot, u32> {
    if widths.len() > MAX_ITEMS {
        return Err(3);
    }
    if !width.is_finite()
        || !pad_x.is_finite()
        || !row_top.is_finite()
        || !row_h.is_finite()
        || widths.iter().any(|w| !w.is_finite())
    {
        return Err(1);
    }
    let mut cells = Vec::new();
    let mut x = 0.0;
    let y0 = row_top - row_h;
    for (i, &tw) in widths.iter().enumerate() {
        let box_width = tw + pad_x * 2.0;
        if x + box_width > width {
            break;
        }
        let rect = [x, y0, x + box_width, row_top];
        cells.push(ToolbarCell {
            index: i as u64,
            rect,
            hit_rect: rect,
        });
        x += box_width;
    }
    let hidden = widths.len().saturating_sub(cells.len()) as u64;
    Ok(ToolbarSnapshot {
        revision,
        total: widths.len() as u64,
        hidden,
        offset: 0.0,
        max_offset: 0.0,
        content_extent: x,
        x_offset: 0.0,
        max_x_offset: 0.0,
        content_width: x,
        viewport: [0.0, y0, width, row_top],
        row_top,
        row_h,
        cells,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn build_category_boxes_snapshot(
    revision: u64,
    count: usize,
    width: f64,
    button_w: f64,
    gap: f64,
    x0: f64,
    row_top: f64,
    row_h: f64,
) -> Result<ToolbarSnapshot, u32> {
    if count > MAX_ITEMS {
        return Err(3);
    }
    if !width.is_finite()
        || !button_w.is_finite()
        || !gap.is_finite()
        || !x0.is_finite()
        || !row_top.is_finite()
        || !row_h.is_finite()
    {
        return Err(1);
    }
    let mut cells = Vec::new();
    let mut x = x0;
    let y0 = row_top - row_h;
    for i in 0..count {
        if x + button_w > width {
            break;
        }
        let rect = [x, y0, x + button_w, row_top];
        cells.push(ToolbarCell {
            index: i as u64,
            rect,
            hit_rect: rect,
        });
        x += button_w + gap;
    }
    let hidden = count.saturating_sub(cells.len()) as u64;
    Ok(ToolbarSnapshot {
        revision,
        total: count as u64,
        hidden,
        offset: 0.0,
        max_offset: 0.0,
        content_extent: x,
        x_offset: 0.0,
        max_x_offset: 0.0,
        content_width: x,
        viewport: [x0, y0, width, row_top],
        row_top,
        row_h,
        cells,
    })
}

pub fn build_scroll_cells_snapshot(
    revision: u64,
    viewport: Rect,
    raw: &[ToolbarCellInput],
) -> Result<ToolbarSnapshot, u32> {
    if raw.len() > MAX_ITEMS {
        return Err(3);
    }
    if !rect_finite(viewport) || raw.iter().any(|c| !rect_finite(c.rect)) {
        return Err(1);
    }
    let cells = clip_cells(viewport, raw);
    let hidden = raw.len().saturating_sub(cells.len()) as u64;
    Ok(ToolbarSnapshot {
        revision,
        total: raw.len() as u64,
        hidden,
        offset: 0.0,
        max_offset: 0.0,
        content_extent: 0.0,
        x_offset: 0.0,
        max_x_offset: 0.0,
        content_width: 0.0,
        viewport,
        row_top: viewport[3],
        row_h: (viewport[3] - viewport[1]).max(0.0),
        cells,
    })
}

impl ToolbarSnapshot {
    pub fn hit(&self, x: f64, y: f64, flags: u32, pad: f64, mark: f64, hot: f64) -> ToolbarHit {
        let none = ToolbarHit {
            kind: HIT_NONE,
            reserved: 0,
            index: -1,
            rect: [0.0; 4],
            hit_rect: [0.0; 4],
        };
        if flags & HIT_FLAG_TAB_ROW != 0 {
            if y < self.row_top - self.row_h || y > self.row_top {
                return none;
            }
            for cell in &self.cells {
                if cell.hit_rect[0] <= x && x < cell.hit_rect[2] {
                    return ToolbarHit {
                        kind: HIT_CELL,
                        reserved: 0,
                        index: cell.index as i64,
                        rect: cell.rect,
                        hit_rect: cell.hit_rect,
                    };
                }
            }
            return none;
        }
        for cell in &self.cells {
            if cell.hit_rect[0] <= x
                && x < cell.hit_rect[2]
                && cell.hit_rect[1] <= y
                && y < cell.hit_rect[3]
            {
                let mut kind = HIT_CELL;
                if flags & HIT_FLAG_CHECK_FLYOUT != 0 {
                    let p = pad.max(0.0);
                    let m = mark.max(0.0);
                    let h = hot.max(0.0);
                    let [cx0, cy0, cx1, cy1] = cell.rect;
                    let size = (m + p * 2.0).max(h).min(cx1 - cx0).min(cy1 - cy0);
                    let fx0 = cx1 - size;
                    let fy0 = cy0;
                    let fx1 = cx1;
                    let fy1 = cy0 + size;
                    if fx0 <= x && x < fx1 && fy0 <= y && y < fy1 {
                        kind = HIT_FLYOUT;
                    }
                }
                return ToolbarHit {
                    kind,
                    reserved: 0,
                    index: cell.index as i64,
                    rect: cell.rect,
                    hit_rect: cell.hit_rect,
                };
            }
        }
        none
    }
}

pub fn context_grid(
    n_buttons: i64,
    width: f64,
    height: f64,
    cell: f64,
    columns: i64,
    min_cell: f64,
) -> Result<(f64, i64), u32> {
    if !width.is_finite() || !height.is_finite() || !cell.is_finite() || !min_cell.is_finite() {
        return Err(1);
    }
    let cols = columns.max(1);
    let count = n_buttons.max(0);
    let mut effective_cell = cell.min(width.max(1.0) / (cols as f64));
    let rows = (count + cols - 1) / cols;
    if rows > 0 && (rows as f64) * effective_cell > height {
        effective_cell = min_cell.max(height / (rows as f64));
    }
    let fit_rows = if effective_cell > 0.0 {
        (height.max(0.0) / effective_cell).floor() as i64
    } else {
        0
    };
    let shown = n_buttons.min(fit_rows.saturating_mul(cols));
    Ok((effective_cell, shown))
}

pub fn scroll_indicator(
    viewport: Rect,
    offset: f64,
    max_offset: f64,
    content_extent: f64,
    width: f64,
    inset: f64,
    minimum: f64,
) -> Result<Option<ScrollIndicator>, u32> {
    if !rect_finite(viewport)
        || !offset.is_finite()
        || !max_offset.is_finite()
        || !content_extent.is_finite()
        || !width.is_finite()
        || !inset.is_finite()
        || !minimum.is_finite()
    {
        return Err(1);
    }
    if max_offset <= 0.0 || content_extent <= 0.0 {
        return Ok(None);
    }
    let [_vx0, vy0, vx1, vy1] = viewport;
    let track = [vx1 - inset - width, vy0 + inset, vx1 - inset, vy1 - inset];
    let height = (track[3] - track[1]).max(0.0);
    if height <= 0.0 {
        return Ok(None);
    }
    let thumb_h = height.min(minimum.max(height * (vy1 - vy0).max(0.0) / content_extent));
    let travel = height - thumb_h;
    let clamped_offset = offset.max(0.0).min(max_offset);
    let top = track[3] - travel * clamped_offset / max_offset;
    let thumb = [track[0], top - thumb_h, track[2], top];
    Ok(Some(ScrollIndicator {
        track,
        thumb,
        travel,
    }))
}

pub fn category_icon(name: &str) -> Option<&'static str> {
    CATEGORY_ICONS
        .iter()
        .find_map(|&(cat, icon)| (cat == name).then_some(icon))
}

pub fn button_hover_text(
    text: &str,
    tooltip: &str,
    left: Option<&str>,
    right: Option<&str>,
    right_tooltip: &str,
    enabled: bool,
    right_enabled: bool,
) -> String {
    let mut parts = Vec::with_capacity(2);
    let primary = if !tooltip.is_empty() {
        tooltip
    } else if !text.is_empty() {
        text
    } else {
        left.unwrap_or("")
    };
    if !primary.is_empty() {
        if enabled {
            parts.push(primary.to_owned());
        } else {
            parts.push(format!("{primary} - not implemented yet"));
        }
    }
    if let Some(r) = right {
        if !r.is_empty() {
            let alt = if !right_tooltip.is_empty() {
                right_tooltip
            } else {
                r
            };
            if right_enabled {
                parts.push(format!("right-click: {alt}"));
            } else {
                parts.push(format!("right-click: {alt} - not implemented yet"));
            }
        }
    }
    parts.join("\n")
}

/// Format sidebar/flyout tooltip paragraph lines for a toolbar button.
#[allow(clippy::too_many_arguments)]
pub fn sidebar_tooltip_lines(
    text: &str,
    tooltip: &str,
    left: Option<&str>,
    right: Option<&str>,
    right_tooltip: &str,
    command_name: Option<&str>,
    link: Option<&str>,
    enabled: bool,
    right_enabled: bool,
) -> Vec<String> {
    let mut lines = Vec::with_capacity(3);
    let primary = [Some(tooltip), Some(text), command_name, left]
        .into_iter()
        .flatten()
        .find(|s| !s.is_empty())
        .unwrap_or("");
    if !primary.is_empty() {
        if enabled {
            lines.push(primary.to_owned());
        } else {
            lines.push(format!("{primary} - not implemented yet"));
        }
    }
    let alternate = [Some(right_tooltip), right]
        .into_iter()
        .flatten()
        .find(|s| !s.is_empty())
        .unwrap_or("");
    if !alternate.is_empty() {
        if right_enabled {
            lines.push(format!("right-click: {alternate}"));
        } else {
            lines.push(format!("right-click: {alternate} - not implemented yet"));
        }
    }
    if let Some(link_name) = link.filter(|s| !s.is_empty()) {
        lines.push(format!("\u{25E2} opens the {link_name} toolbar"));
    }
    lines
}

/// Extract command-line answers from tokenized macro steps after starting `command`.
/// Returns `None` when the macro does not start `command`, else `Some((answers, has_rest))`.
pub fn macro_lines_from_steps(steps: &[Value], command: &str) -> Option<(Vec<String>, bool)> {
    if command.is_empty() {
        return None;
    }
    let filtered: Vec<&Value> = steps
        .iter()
        .filter(|st| st.get("kind").and_then(Value::as_str) != Some("cancel"))
        .collect();
    let first = filtered.first()?;
    if first.get("kind").and_then(Value::as_str) != Some("command") {
        return None;
    }
    let first_name = first.get("name").and_then(Value::as_str).unwrap_or("");
    if !first_name.eq_ignore_ascii_case(command)
        && first_name.to_lowercase() != command.to_lowercase()
    {
        return None;
    }
    let mut answers = Vec::new();
    for (idx, st) in filtered.iter().enumerate().skip(1) {
        let kind = st.get("kind").and_then(Value::as_str).unwrap_or("");
        match kind {
            "pause" => {
                let has_rest = filtered[idx + 1..]
                    .iter()
                    .any(|x| x.get("kind").and_then(Value::as_str) != Some("pause"));
                return Some((answers, has_rest));
            }
            "command" => {
                let name = st.get("name").and_then(Value::as_str).unwrap_or("");
                answers.push(name.to_owned());
            }
            "option" => {
                let name = st
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim_start_matches(['_', '-']);
                let value = st
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim_start_matches('_');
                answers.push(format!("{name}={value}"));
            }
            "text" => {
                let value = st
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim_start_matches('_');
                answers.push(value.to_owned());
            }
            "enter" => {
                answers.push(String::new());
            }
            _ => {}
        }
    }
    Some((answers, false))
}

pub fn activation_plan(
    left: Option<&str>,
    right: Option<&str>,
    preset: &[String],
    macro_steps: Option<&[Value]>,
    is_right: bool,
) -> (Vec<String>, bool) {
    let command = if is_right { right } else { left };
    let Some(cmd) = command.filter(|c| !c.is_empty()) else {
        return (Vec::new(), false);
    };
    if !is_right && !preset.is_empty() {
        let mut lines = Vec::with_capacity(1 + preset.len());
        lines.push(cmd.to_owned());
        lines.extend(preset.iter().cloned());
        return (lines, false);
    }
    if let Some(steps) = macro_steps {
        if let Some((answers, has_rest)) = macro_lines_from_steps(steps, cmd) {
            let mut lines = Vec::with_capacity(1 + answers.len());
            lines.push(cmd.to_owned());
            lines.extend(answers);
            return (lines, has_rest);
        }
    }
    (vec![cmd.to_owned()], false)
}

fn json_f64(obj: &serde_json::Map<String, Value>, key: &str) -> Result<f64, u32> {
    let v = obj.get(key).and_then(Value::as_f64).ok_or(2u32)?;
    if !v.is_finite() {
        return Err(1);
    }
    Ok(v)
}

fn json_rect(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Rect, u32> {
    let arr = obj.get(key).and_then(Value::as_array).ok_or(2u32)?;
    if arr.len() != 4 {
        return Err(2);
    }
    let mut rect = [0.0; 4];
    for (slot, val) in rect.iter_mut().zip(arr.iter()) {
        let n = val.as_f64().ok_or(2u32)?;
        if !n.is_finite() {
            return Err(1);
        }
        *slot = n;
    }
    Ok(rect)
}

/// Stateless JSON query dispatcher for `narwhal_ui_toolbar_query`.
/// Ops:
/// - 0: bounded_scroll_offset
/// - 1: context_grid
/// - 2: scroll_indicator
/// - 3: category_icon
/// - 4: macro_lines_from_steps
/// - 5: button_hover_text
/// - 6: activation_plan
/// - 7: tab_meta (container, tab_names, default_tab from content.rs)
/// - 8: coverage (enabled, total from content.rs)
/// - 9: sidebar_tooltip_lines
pub fn query(op: u32, input: &[u8]) -> Result<Vec<u8>, u32> {
    let val: Value = serde_json::from_slice(input).map_err(|_| 2u32)?;
    let obj = val.as_object().ok_or(2u32)?;
    let result = match op {
        0 => {
            let offset = json_f64(obj, "offset")?;
            let content_extent = json_f64(obj, "content_extent")?;
            let viewport_extent = json_f64(obj, "viewport_extent")?;
            let (clamped, maximum) = bounded_scroll_offset(offset, content_extent, viewport_extent);
            json!({"offset": clamped, "max_offset": maximum})
        }
        1 => {
            let n_buttons = obj.get("n_buttons").and_then(Value::as_i64).ok_or(2u32)?;
            let width = json_f64(obj, "width")?;
            let height = json_f64(obj, "height")?;
            let cell = json_f64(obj, "cell")?;
            let columns = obj
                .get("columns")
                .and_then(Value::as_i64)
                .unwrap_or(CONTEXT_COLUMNS as i64);
            let min_cell = obj
                .get("min_cell")
                .and_then(Value::as_f64)
                .unwrap_or(CONTEXT_MIN_CELL);
            let (eff_cell, shown) =
                context_grid(n_buttons, width, height, cell, columns, min_cell)?;
            json!({"cell": eff_cell, "shown": shown})
        }
        2 => {
            let viewport = json_rect(obj, "viewport")?;
            let offset = json_f64(obj, "offset")?;
            let max_offset = json_f64(obj, "max_offset")?;
            let content_extent = json_f64(obj, "content_extent")?;
            let width = obj.get("width").and_then(Value::as_f64).unwrap_or(6.0);
            let inset = obj.get("inset").and_then(Value::as_f64).unwrap_or(2.0);
            let minimum = obj.get("minimum").and_then(Value::as_f64).unwrap_or(24.0);
            match scroll_indicator(
                viewport,
                offset,
                max_offset,
                content_extent,
                width,
                inset,
                minimum,
            )? {
                Some(ind) => json!({
                    "track": ind.track,
                    "thumb": ind.thumb,
                    "travel": ind.travel,
                }),
                None => Value::Null,
            }
        }
        3 => {
            let name = obj.get("name").and_then(Value::as_str).unwrap_or("");
            match category_icon(name) {
                Some(icon) => json!({"icon": icon}),
                None => json!({"icon": null}),
            }
        }
        4 => {
            let command = obj.get("command").and_then(Value::as_str).unwrap_or("");
            let steps = obj.get("steps").and_then(Value::as_array).ok_or(2u32)?;
            match macro_lines_from_steps(steps, command) {
                Some((answers, rest)) => json!({"answers": answers, "rest": rest}),
                None => Value::Null,
            }
        }
        5 => {
            let text = obj.get("text").and_then(Value::as_str).unwrap_or("");
            let tooltip = obj.get("tooltip").and_then(Value::as_str).unwrap_or("");
            let left = obj.get("left").and_then(Value::as_str);
            let right = obj.get("right").and_then(Value::as_str);
            let right_tooltip = obj
                .get("right_tooltip")
                .and_then(Value::as_str)
                .unwrap_or("");
            let enabled = obj.get("enabled").and_then(Value::as_bool).ok_or(2u32)?;
            let right_enabled = obj
                .get("right_enabled")
                .and_then(Value::as_bool)
                .ok_or(2u32)?;
            let hover = button_hover_text(
                text,
                tooltip,
                left,
                right,
                right_tooltip,
                enabled,
                right_enabled,
            );
            json!({"hover": hover})
        }
        6 => {
            let left = obj.get("left").and_then(Value::as_str);
            let right = obj.get("right").and_then(Value::as_str);
            let is_right = obj
                .get("right_click")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let preset: Vec<String> = match obj.get("preset") {
                Some(Value::Array(arr)) => arr
                    .iter()
                    .map(|v| v.as_str().map(str::to_owned).ok_or(2u32))
                    .collect::<Result<Vec<_>, _>>()?,
                Some(Value::Null) | None => Vec::new(),
                _ => return Err(2),
            };
            let steps = match obj.get("steps") {
                Some(Value::Array(arr)) => Some(arr.as_slice()),
                Some(Value::Null) | None => None,
                _ => return Err(2),
            };
            let (lines, has_rest) = activation_plan(left, right, &preset, steps, is_right);
            json!({"lines": lines, "has_rest": has_rest})
        }
        7 => {
            let (container, tab_names) = content::toolbar_meta()?;
            let default_tab = tab_names.first().cloned();
            json!({
                "container": container,
                "tab_names": tab_names,
                "default_tab": default_tab,
            })
        }
        8 => {
            let arr = obj
                .get("implemented")
                .and_then(Value::as_array)
                .filter(|a| a.len() <= 8192)
                .ok_or(2u32)?;
            let mut implemented = BTreeSet::new();
            for item in arr {
                let s = item.as_str().ok_or(2u32)?;
                if s.len() > 4096 {
                    return Err(3);
                }
                implemented.insert(s.to_owned());
            }
            let (enabled, total) = content::toolbar_coverage(&implemented)?;
            json!({"enabled": enabled, "total": total})
        }
        9 => {
            let is_none = obj.get("is_none").and_then(Value::as_bool).unwrap_or(false);
            if is_none {
                json!({"lines": []})
            } else {
                let text = obj.get("text").and_then(Value::as_str).unwrap_or("");
                let tooltip = obj.get("tooltip").and_then(Value::as_str).unwrap_or("");
                let left = obj.get("left").and_then(Value::as_str);
                let right = obj.get("right").and_then(Value::as_str);
                let right_tooltip = obj
                    .get("right_tooltip")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let command_name = obj.get("command_name").and_then(Value::as_str);
                let link = obj.get("link").and_then(Value::as_str);
                let enabled = obj.get("enabled").and_then(Value::as_bool).ok_or(2u32)?;
                let right_enabled = obj
                    .get("right_enabled")
                    .and_then(Value::as_bool)
                    .ok_or(2u32)?;
                let lines = sidebar_tooltip_lines(
                    text,
                    tooltip,
                    left,
                    right,
                    right_tooltip,
                    command_name,
                    link,
                    enabled,
                    right_enabled,
                );
                json!({"lines": lines})
            }
        }
        _ => return Err(1),
    };
    let bytes = serde_json::to_vec(&result).map_err(|_| 4u32)?;
    if bytes.len() > MAX_QUERY_BYTES {
        return Err(3);
    }
    Ok(bytes)
}
