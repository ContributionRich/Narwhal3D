//! OURS popup paint snapshot and workspace region union (#829).
//!
//! Ported from `narwhal3d/shell_popup.py` (`_intersection`, `region_rect`, `draw`)
//! and `narwhal3d/workspace_overlay.py` (`region`).
//!
//! Preserves source decoration placement, shortcut/label clipping, region-local
//! translation, and read-only workspace region union. Explicit error, revision,
//! capacity, alignment, and overlap policies are OURS.
//!
//! Exports (Popup Paint ABI 1):
//! - `narwhal_ui_popup_paint_abi`
//! - `narwhal_ui_popup_paint_snapshot`
//! - `narwhal_ui_popup_rect_intersect`
//! - `narwhal_ui_popup_region_rect`
//! - `narwhal_ui_workspace_bounds`

use crate::draw_list::DrawList;
pub use crate::popup::{Hit, Measure, Panel, Part, Popup, Rect, Row, MAX_DEPTH, MAX_ROWS};
pub use crate::text_metrics::{TextMetricCache, TextMetricEpoch};

pub const FONT_SIZE: f64 = 12.0;
pub const TITLE_FONT_SIZE: f64 = 11.0;
pub const PADDING: f64 = 4.0;
pub const MAX_COORD: f64 = 1e12;
pub const MAX_SCALE: f64 = 1e6;
pub const MAX_WORKSPACE_REGIONS: usize = 4096;
pub const MAX_PANELS: usize = MAX_DEPTH;
pub const MAX_STRINGS_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_ITEMS: usize = 262_144;
pub const MAX_TEXT_BYTES: usize = 8 * 1024 * 1024;

pub const STATUS_OK: u32 = 0;
pub const STATUS_ERR_ARG: u32 = 1;
pub const STATUS_ERR_STALE: u32 = 2;
pub const STATUS_ERR_SHORT: u32 = 3;
pub const STATUS_ERR_BOUND: u32 = 4;

pub const PANEL_FLAG_HAS_UP: u32 = 1 << 0;
pub const PANEL_FLAG_HAS_DOWN: u32 = 1 << 1;
const VALID_PANEL_FLAGS: u32 = PANEL_FLAG_HAS_UP | PANEL_FLAG_HAS_DOWN;

pub const ROW_FLAG_SEPARATOR: u32 = 1 << 0;
pub const ROW_FLAG_ENABLED: u32 = 1 << 1;
pub const ROW_FLAG_HAS_CHILDREN: u32 = 1 << 2;
pub const ROW_FLAG_HAS_ACTION: u32 = 1 << 3;
pub const ROW_FLAG_DANGER: u32 = 1 << 4;
pub const ROW_FLAG_CHECKED: u32 = 1 << 5;
const VALID_ROW_FLAGS: u32 = ROW_FLAG_SEPARATOR
    | ROW_FLAG_ENABLED
    | ROW_FLAG_HAS_CHILDREN
    | ROW_FLAG_HAS_ACTION
    | ROW_FLAG_DANGER
    | ROW_FLAG_CHECKED;

pub const ITEM_KIND_PANEL_BG: u32 = 0;
pub const ITEM_KIND_SEPARATOR: u32 = 1;
pub const ITEM_KIND_SELECTED_ROW: u32 = 2;
pub const ITEM_KIND_TITLE_TEXT: u32 = 3;
pub const ITEM_KIND_CHILD_GLYPH: u32 = 4;
pub const ITEM_KIND_SHORTCUT_TEXT: u32 = 5;
pub const ITEM_KIND_LABEL_TEXT: u32 = 6;
pub const ITEM_KIND_CHECKED_GLYPH: u32 = 7;
pub const ITEM_KIND_SCROLL_UP_GLYPH: u32 = 8;
pub const ITEM_KIND_SCROLL_DOWN_GLYPH: u32 = 9;

/// OURS explicit error taxonomy for popup paint snapshots and workspace bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiError {
    InvalidArgument,
    NonFiniteInput,
    InvalidUtf8,
    StaleRevision,
    CapacityExceeded,
    Overflow,
    UnsupportedVariant,
    MetricFailure,
    DrawListFailed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorkspaceRegion {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub is_window: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PopupTheme {
    pub menu_bg: [f64; 4],
    pub border_strong: [f64; 4],
    pub border: [f64; 4],
    pub accent: [f64; 4],
    pub text: [f64; 4],
    pub text_muted: [f64; 4],
    pub text_disabled: [f64; 4],
    pub bar_text_strong: [f64; 4],
    pub danger_normal: [f64; 4],
    pub danger_selected: [f64; 4],
    pub chip_radius: f64,
}

impl Default for PopupTheme {
    fn default() -> Self {
        Self {
            menu_bg: [0.16, 0.16, 0.17, 1.0],
            border_strong: [0.35, 0.35, 0.37, 1.0],
            border: [0.25, 0.25, 0.27, 1.0],
            accent: [0.20, 0.45, 0.85, 1.0],
            text: [0.92, 0.92, 0.92, 1.0],
            text_muted: [0.65, 0.65, 0.68, 1.0],
            text_disabled: [0.45, 0.45, 0.48, 1.0],
            bar_text_strong: [1.0, 1.0, 1.0, 1.0],
            danger_normal: [208.0 / 255.0, 77.0 / 255.0, 93.0 / 255.0, 1.0],
            danger_selected: [1.0, 0.85, 0.87, 1.0],
            chip_radius: 4.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowPresentation {
    pub label: String,
    pub shortcut: String,
    pub shortcut_width: f64,
    pub separator: bool,
    pub enabled: bool,
    pub has_children: bool,
    pub has_action: bool,
    pub danger: bool,
    pub checked: bool,
}

impl Default for RowPresentation {
    fn default() -> Self {
        Self {
            label: String::new(),
            shortcut: String::new(),
            shortcut_width: 0.0,
            separator: false,
            enabled: true,
            has_children: false,
            has_action: false,
            danger: false,
            checked: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintItemKind {
    PanelBg,
    Separator,
    SelectedRow,
    TitleText,
    ChildGlyph,
    ShortcutText,
    LabelText,
    CheckedGlyph,
    ScrollUpGlyph,
    ScrollDownGlyph,
}

impl PaintItemKind {
    pub fn as_u32(self) -> u32 {
        match self {
            Self::PanelBg => ITEM_KIND_PANEL_BG,
            Self::Separator => ITEM_KIND_SEPARATOR,
            Self::SelectedRow => ITEM_KIND_SELECTED_ROW,
            Self::TitleText => ITEM_KIND_TITLE_TEXT,
            Self::ChildGlyph => ITEM_KIND_CHILD_GLYPH,
            Self::ShortcutText => ITEM_KIND_SHORTCUT_TEXT,
            Self::LabelText => ITEM_KIND_LABEL_TEXT,
            Self::CheckedGlyph => ITEM_KIND_CHECKED_GLYPH,
            Self::ScrollUpGlyph => ITEM_KIND_SCROLL_UP_GLYPH,
            Self::ScrollDownGlyph => ITEM_KIND_SCROLL_DOWN_GLYPH,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PaintItem {
    pub kind: PaintItemKind,
    pub panel_index: usize,
    pub row_index: Option<usize>,
    /// Local rectangle for rect/panel items, or local clip rectangle for text items.
    pub rect: Rect,
    /// Local text baseline origin `[x, y]` for text items; `[0.0, 0.0]` for rect items.
    pub origin: [f64; 2],
    /// Scaled font size for text items; border width for `PanelBg`; `0.0` otherwise.
    pub font_size: f64,
    /// Scaled corner radius for `PanelBg`; `0.0` otherwise.
    pub radius: f64,
    pub color: [f64; 4],
    pub border_color: [f64; 4],
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PopupPaintSnapshot {
    pub layout_revision: u64,
    pub window_id: u64,
    pub region_bounds: Rect,
    pub origin: [f64; 2],
    pub scale: f64,
    pub items: Vec<PaintItem>,
}

fn check_finite(values: &[f64]) -> Result<(), UiError> {
    if values.iter().all(|v| v.is_finite()) {
        Ok(())
    } else {
        Err(UiError::NonFiniteInput)
    }
}

fn check_bounded_coord(values: &[f64]) -> Result<(), UiError> {
    check_finite(values)?;
    if values.iter().all(|v| v.abs() <= MAX_COORD) {
        Ok(())
    } else {
        Err(UiError::Overflow)
    }
}

fn check_theme(theme: &PopupTheme) -> Result<(), UiError> {
    for c in [
        &theme.menu_bg,
        &theme.border_strong,
        &theme.border,
        &theme.accent,
        &theme.text,
        &theme.text_muted,
        &theme.text_disabled,
        &theme.bar_text_strong,
        &theme.danger_normal,
        &theme.danger_selected,
    ] {
        check_finite(c)?;
    }
    check_finite(&[theme.chip_radius])?;
    if !(0.0..=MAX_COORD).contains(&theme.chip_radius) {
        return Err(UiError::InvalidArgument);
    }
    Ok(())
}

/// Exact open-interval rectangle intersection matching `shell_popup._intersection`.
/// Touching rectangles (where `x0 == x1` or `y0 == y1`) return `Ok(None)`.
pub fn rect_intersection(a: Rect, b: Rect) -> Result<Option<Rect>, UiError> {
    check_finite(&a)?;
    check_finite(&b)?;
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = a[2].min(b[2]);
    let y1 = a[3].min(b[3]);
    if x0 < x1 && y0 < y1 {
        Ok(Some([x0, y0, x1, y1]))
    } else {
        Ok(None)
    }
}

/// Translate a window-space rectangle into region-local coordinates, matching
/// `shell_popup.region_rect`.
pub fn region_rect(rect: Rect, origin: [f64; 2]) -> Result<Rect, UiError> {
    check_finite(&rect)?;
    check_finite(&origin)?;
    let out = [
        rect[0] - origin[0],
        rect[1] - origin[1],
        rect[2] - origin[0],
        rect[3] - origin[1],
    ];
    if out.iter().all(|v| v.is_finite()) {
        Ok(out)
    } else {
        Err(UiError::Overflow)
    }
}

/// Read-only union of valid `WINDOW` regions, returning `[x, y, width, height]`,
/// matching `workspace_overlay.region`. Zero-size and non-WINDOW regions are excluded.
pub fn workspace_bounds(regions: &[WorkspaceRegion]) -> Result<Option<Rect>, UiError> {
    if regions.len() > MAX_WORKSPACE_REGIONS {
        return Err(UiError::CapacityExceeded);
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_right = f64::NEG_INFINITY;
    let mut max_top = f64::NEG_INFINITY;
    let mut any = false;

    for r in regions {
        check_finite(&[r.x, r.y, r.width, r.height])?;
        if !r.is_window || r.width <= 0.0 || r.height <= 0.0 {
            continue;
        }
        let right = r.x + r.width;
        let top = r.y + r.height;
        if !right.is_finite() || !top.is_finite() {
            return Err(UiError::Overflow);
        }
        min_x = min_x.min(r.x);
        min_y = min_y.min(r.y);
        max_right = max_right.max(right);
        max_top = max_top.max(top);
        any = true;
    }

    if !any {
        return Ok(None);
    }
    let width = max_right - min_x;
    let height = max_top - min_y;
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err(UiError::Overflow);
    }
    Ok(Some([min_x, min_y, width, height]))
}

/// Measure UTF-8 shortcut strings using the existing `TextMetricCache` by Unicode
/// scalar values (`&[u32]`), never byte-count-as-width.
pub fn measure_shortcut_widths_with_cache(
    cache: &mut TextMetricCache,
    shortcuts: &[&str],
    mut provider: impl FnMut(&[u32]) -> Result<f64, ()>,
) -> Result<Vec<f64>, UiError> {
    if shortcuts.len() > MAX_ROWS {
        return Err(UiError::CapacityExceeded);
    }
    let mut widths = Vec::with_capacity(shortcuts.len());
    for s in shortcuts {
        if s.is_empty() {
            widths.push(0.0);
            continue;
        }
        let codepoints: Vec<u32> = s.chars().map(u32::from).collect();
        let w = cache
            .measure(&codepoints, &mut provider)
            .map_err(|_| UiError::MetricFailure)?;
        if !w.is_finite() || !(0.0..=MAX_COORD).contains(&w) {
            return Err(UiError::MetricFailure);
        }
        widths.push(w);
    }
    Ok(widths)
}

#[allow(clippy::too_many_arguments)]
fn push_clipped_text(
    items: &mut Vec<PaintItem>,
    kind: PaintItemKind,
    panel_index: usize,
    row_index: Option<usize>,
    x: f64,
    y: f64,
    text: &str,
    clip: Rect,
    bounds: Rect,
    origin: [f64; 2],
    color: [f64; 4],
    font_size: f64,
) -> Result<(), UiError> {
    let Some(clipped) = rect_intersection(clip, bounds)? else {
        return Ok(());
    };
    let local_clip = region_rect(clipped, origin)?;
    let lx = x - origin[0];
    let ly = y - origin[1];
    if !lx.is_finite() || !ly.is_finite() {
        return Err(UiError::Overflow);
    }
    if items.len() >= MAX_ITEMS {
        return Err(UiError::CapacityExceeded);
    }
    items.push(PaintItem {
        kind,
        panel_index,
        row_index,
        rect: local_clip,
        origin: [lx, ly],
        font_size,
        radius: 0.0,
        color,
        border_color: [0.0; 4],
        text: text.to_owned(),
    });
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn push_clipped_rect(
    items: &mut Vec<PaintItem>,
    kind: PaintItemKind,
    panel_index: usize,
    row_index: Option<usize>,
    box_rect: Rect,
    bounds: Rect,
    origin: [f64; 2],
    color: [f64; 4],
) -> Result<(), UiError> {
    let Some(clipped) = rect_intersection(box_rect, bounds)? else {
        return Ok(());
    };
    let local_rect = region_rect(clipped, origin)?;
    if items.len() >= MAX_ITEMS {
        return Err(UiError::CapacityExceeded);
    }
    items.push(PaintItem {
        kind,
        panel_index,
        row_index,
        rect: local_rect,
        origin: [0.0, 0.0],
        font_size: 0.0,
        radius: 0.0,
        color,
        border_color: [0.0; 4],
        text: String::new(),
    });
    Ok(())
}

/// Build an immutable region-local paint snapshot from existing `Popup` panels,
/// typed row presentations (with caller-measured shortcut widths), region bounds,
/// scale, theme, layout revision, and window id.
///
/// Existing `Popup::hit` remains the sole row hit engine.
#[allow(clippy::too_many_arguments)]
pub fn popup_paint_snapshot(
    panels: &[Panel],
    panel_titles: &[&str],
    rows: &[RowPresentation],
    region_bounds: Rect,
    scale: f64,
    theme: &PopupTheme,
    actual_layout_revision: u64,
    expected_layout_revision: u64,
    window_id: u64,
) -> Result<PopupPaintSnapshot, UiError> {
    if actual_layout_revision != expected_layout_revision {
        return Err(UiError::StaleRevision);
    }
    if panels.len() > MAX_PANELS || rows.len() > MAX_ROWS || panel_titles.len() != panels.len() {
        return Err(UiError::InvalidArgument);
    }
    check_bounded_coord(&region_bounds)?;
    if region_bounds[0] >= region_bounds[2] || region_bounds[1] >= region_bounds[3] {
        return Err(UiError::InvalidArgument);
    }
    check_finite(&[scale])?;
    if scale <= 0.0 || scale > MAX_SCALE {
        return Err(UiError::InvalidArgument);
    }
    check_theme(theme)?;

    let origin = [region_bounds[0], region_bounds[1]];
    let mut items = Vec::new();
    let s = scale;

    for (panel_index, panel) in panels.iter().enumerate() {
        check_bounded_coord(&panel.rect)?;
        check_bounded_coord(&panel.body)?;
        check_finite(&[panel.offset, panel.max_scroll])?;
        if let Some(up) = panel.up {
            check_bounded_coord(&up)?;
        }
        if let Some(down) = panel.down {
            check_bounded_coord(&down)?;
        }
        if panel.rows.len() != panel.count
            || panel.start > rows.len()
            || panel.count > rows.len() - panel.start
        {
            return Err(UiError::InvalidArgument);
        }
        if let Some(sel) = panel.selected {
            if sel >= panel.count {
                return Err(UiError::InvalidArgument);
            }
        }
        for r in &panel.rows {
            check_bounded_coord(r)?;
        }
        let title = panel_titles[panel_index];
        if title.as_bytes().contains(&0) {
            return Err(UiError::InvalidUtf8);
        }

        if rect_intersection(panel.rect, region_bounds)?.is_none() {
            continue;
        }

        let local_panel = region_rect(panel.rect, origin)?;
        if items.len() >= MAX_ITEMS {
            return Err(UiError::CapacityExceeded);
        }
        items.push(PaintItem {
            kind: PaintItemKind::PanelBg,
            panel_index,
            row_index: None,
            rect: local_panel,
            origin: [0.0, 0.0],
            font_size: s,
            radius: theme.chip_radius * s,
            color: theme.menu_bg,
            border_color: theme.border_strong,
            text: String::new(),
        });

        let [x0, _y0, x1, y1] = panel.rect;
        if !title.is_empty() {
            push_clipped_text(
                &mut items,
                PaintItemKind::TitleText,
                panel_index,
                None,
                x0 + 10.0 * s,
                y1 - (PADDING + 14.0) * s,
                title,
                panel.rect,
                region_bounds,
                origin,
                theme.text_muted,
                TITLE_FONT_SIZE * s,
            )?;
        }

        for (index, box_rect) in panel.rows.iter().enumerate() {
            let row = &rows[panel.start + index];
            if row.label.as_bytes().contains(&0) || row.shortcut.as_bytes().contains(&0) {
                return Err(UiError::InvalidUtf8);
            }
            check_finite(&[row.shortcut_width])?;
            if !(0.0..=MAX_COORD).contains(&row.shortcut_width) {
                return Err(UiError::InvalidArgument);
            }

            let Some(visible) = rect_intersection(*box_rect, panel.body)? else {
                continue;
            };

            if row.separator {
                let cy = (box_rect[1] + box_rect[3]) / 2.0;
                if let Some(line) =
                    rect_intersection([x0 + 4.0 * s, cy, x1 - 4.0 * s, cy + s], panel.body)?
                {
                    push_clipped_rect(
                        &mut items,
                        PaintItemKind::Separator,
                        panel_index,
                        Some(index),
                        line,
                        region_bounds,
                        origin,
                        theme.border,
                    )?;
                }
                continue;
            }

            let selected = panel.selected == Some(index);
            if selected {
                push_clipped_rect(
                    &mut items,
                    PaintItemKind::SelectedRow,
                    panel_index,
                    Some(index),
                    visible,
                    region_bounds,
                    origin,
                    theme.accent,
                )?;
            }

            let available = row.enabled && (row.has_children || row.has_action);
            let mut ink = if !available {
                theme.text_disabled
            } else if selected {
                theme.bar_text_strong
            } else {
                theme.text
            };
            if available && row.danger {
                ink = if selected {
                    theme.danger_selected
                } else {
                    theme.danger_normal
                };
            }

            let baseline = box_rect[1] + 6.0 * s;
            let mut right = x1 - 14.0 * s;
            if row.has_children {
                push_clipped_text(
                    &mut items,
                    PaintItemKind::ChildGlyph,
                    panel_index,
                    Some(index),
                    right - 2.0 * s,
                    baseline,
                    "›",
                    visible,
                    region_bounds,
                    origin,
                    ink,
                    FONT_SIZE * s,
                )?;
                right -= 16.0 * s;
            }
            if !row.shortcut.is_empty() {
                let tw = row.shortcut_width;
                let sx = (x0 + 28.0 * s).max(right - tw);
                push_clipped_text(
                    &mut items,
                    PaintItemKind::ShortcutText,
                    panel_index,
                    Some(index),
                    sx,
                    baseline,
                    &row.shortcut,
                    visible,
                    region_bounds,
                    origin,
                    ink,
                    FONT_SIZE * s,
                )?;
                right = sx - 18.0 * s;
            }
            if let Some(label_clip) =
                rect_intersection(visible, [x0 + 28.0 * s, box_rect[1], right, box_rect[3]])?
            {
                push_clipped_text(
                    &mut items,
                    PaintItemKind::LabelText,
                    panel_index,
                    Some(index),
                    x0 + 28.0 * s,
                    baseline,
                    &row.label,
                    label_clip,
                    region_bounds,
                    origin,
                    ink,
                    FONT_SIZE * s,
                )?;
            }
            if row.checked {
                push_clipped_text(
                    &mut items,
                    PaintItemKind::CheckedGlyph,
                    panel_index,
                    Some(index),
                    x0 + 9.0 * s,
                    baseline,
                    "✓",
                    visible,
                    region_bounds,
                    origin,
                    ink,
                    FONT_SIZE * s,
                )?;
            }
        }

        for (scroll_box, kind, symbol, active) in [
            (
                panel.up,
                PaintItemKind::ScrollUpGlyph,
                "▴",
                panel.offset > 0.0,
            ),
            (
                panel.down,
                PaintItemKind::ScrollDownGlyph,
                "▾",
                panel.offset < panel.max_scroll,
            ),
        ] {
            if let Some(sb) = scroll_box {
                push_clipped_text(
                    &mut items,
                    kind,
                    panel_index,
                    None,
                    (x0 + x1) / 2.0 - 4.0 * s,
                    sb[1] + 2.0 * s,
                    symbol,
                    sb,
                    region_bounds,
                    origin,
                    if active {
                        theme.text
                    } else {
                        theme.text_disabled
                    },
                    FONT_SIZE * s,
                )?;
            }
        }
    }

    Ok(PopupPaintSnapshot {
        layout_revision: actual_layout_revision,
        window_id,
        region_bounds,
        origin,
        scale,
        items,
    })
}

/// Convenience wrapper taking an existing `Popup` directly so callers reuse its
/// `panels`, `scale`, and `layout_revision`.
pub fn popup_paint_snapshot_from_popup(
    popup: &Popup,
    root_title: &str,
    rows: &[RowPresentation],
    region_bounds: Rect,
    theme: &PopupTheme,
    expected_layout_revision: u64,
    window_id: u64,
) -> Result<PopupPaintSnapshot, UiError> {
    let titles: Vec<&str> = (0..popup.panels.len())
        .map(|depth| if depth == 0 { root_title } else { "" })
        .collect();
    popup_paint_snapshot(
        &popup.panels,
        &titles,
        rows,
        region_bounds,
        popup.scale,
        theme,
        popup.layout_revision,
        expected_layout_revision,
        window_id,
    )
}

/// Triangles filling `[x0, y0, x1, y1]` with corners of `radius` (6 segments per
/// corner, fanned from the centre), as flat `x, y` pairs. The host painter's own
/// rounded-rectangle tessellation, so the native list paints the same pixels.
pub fn round_rect_tris(rect: Rect, radius: f64) -> Vec<f32> {
    const SEGMENTS: usize = 6;
    let [x0, y0, x1, y1] = rect;
    let r = radius.min((x1 - x0) / 2.0).min((y1 - y0) / 2.0).max(0.0);
    if r <= 0.0 {
        return [x0, y0, x1, y0, x0, y1, x1, y0, x1, y1, x0, y1]
            .map(|v| v as f32)
            .to_vec();
    }
    let half = 0.5 * std::f64::consts::PI;
    let corners = [
        (x1 - r, y1 - r, 0.0),
        (x0 + r, y1 - r, half),
        (x0 + r, y0 + r, std::f64::consts::PI),
        (x1 - r, y0 + r, 1.5 * std::f64::consts::PI),
    ];
    let mut outline = Vec::with_capacity(4 * (SEGMENTS + 1));
    for (cx, cy, start) in corners {
        for k in 0..=SEGMENTS {
            let a = start + half * k as f64 / SEGMENTS as f64;
            outline.push((cx + r * a.cos(), cy + r * a.sin()));
        }
    }
    let centre = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let mut tris = Vec::with_capacity(outline.len() * 6);
    for k in 0..outline.len() {
        let (p, q) = (outline[k], outline[(k + 1) % outline.len()]);
        for v in [centre, p, q] {
            tris.push(v.0 as f32);
            tris.push(v.1 as f32);
        }
    }
    tris
}

/// A popup's paint presentation, as a host hands it over once per `open`: the root
/// title and one entry per flattened row (the same order as `Popup::rows`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PopupPresentation {
    pub title: String,
    pub rows: Vec<RowPresentation>,
}

/// The popup's whole window as one Draw-list ABI 4 list: what a host paints on top
/// of everything else. `window` is `[width, height]` in pixels; the list covers it
/// from the origin. The native host calls this directly; the Blender adapter only
/// publishes the bytes.
pub fn popup_window_draw_list(
    popup: &Popup,
    presentation: &PopupPresentation,
    theme: &PopupTheme,
    window: [u32; 2],
    stage: u32,
    font: u32,
) -> Result<Vec<u8>, UiError> {
    if presentation.rows.len() != popup.rows.len() {
        return Err(UiError::StaleRevision);
    }
    if window[0] == 0 || window[1] == 0 {
        return Err(UiError::InvalidArgument);
    }
    let bounds = [0.0, 0.0, f64::from(window[0]), f64::from(window[1])];
    let snapshot = popup_paint_snapshot_from_popup(
        popup,
        &presentation.title,
        &presentation.rows,
        bounds,
        theme,
        popup.layout_revision,
        0,
    )?;
    snapshot.encode_draw_list(window[0], window[1], stage, font)
}

impl PopupPaintSnapshot {
    /// Encode the snapshot as one Draw-list ABI 4 list, `width` x `height` pixels.
    ///
    /// The op sequence is the one the shell popup's host draw pass produced when
    /// recorded: alpha blend on, each panel a bordered rounded rectangle (border
    /// fan, then the inset fill fan), separators and the selection as rects, and
    /// every non-empty text run behind its BLF clip rectangle (recorded only when
    /// the rectangle changes), then alpha blend restored.
    pub fn encode_draw_list(
        &self,
        width: u32,
        height: u32,
        stage: u32,
        font: u32,
    ) -> Result<Vec<u8>, UiError> {
        let fail = |_| UiError::DrawListFailed;
        let mut dl = DrawList::new(width, height, stage).map_err(fail)?;
        dl.blend(true).map_err(fail)?;
        let mut clip: Option<Rect> = None;
        for item in &self.items {
            match item.kind {
                PaintItemKind::PanelBg => {
                    let bw = item.font_size;
                    let [x0, y0, x1, y1] = item.rect;
                    dl.tris(&round_rect_tris(item.rect, item.radius), item.border_color)
                        .map_err(fail)?;
                    let inner = [x0 + bw, y0 + bw, x1 - bw, y1 - bw];
                    dl.tris(
                        &round_rect_tris(inner, (item.radius - bw).max(0.0)),
                        item.color,
                    )
                    .map_err(fail)?;
                }
                PaintItemKind::Separator | PaintItemKind::SelectedRow => {
                    dl.rect(item.rect, item.color).map_err(fail)?;
                }
                _ => {
                    if item.text.is_empty() {
                        continue;
                    }
                    if clip != Some(item.rect) {
                        dl.text_clip(font, true, item.rect).map_err(fail)?;
                        clip = Some(item.rect);
                    }
                    dl.text(
                        item.origin[0],
                        item.origin[1],
                        item.font_size,
                        font,
                        item.color,
                        item.text.as_bytes(),
                    )
                    .map_err(fail)?;
                }
            }
        }
        dl.blend(true).map_err(fail)?;
        dl.finish().map_err(fail)
    }
}

// ---------------------------------------------------------------------------
// C ABI (Popup Paint ABI 1)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalWorkspaceRegion {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub is_window: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalPopupPaintRequest {
    pub layout_revision: u64,
    pub expected_layout_revision: u64,
    pub window_id: u64,
    pub region_bounds: [f64; 4],
    pub scale: f64,
    pub chip_radius: f64,
    pub menu_bg: [f64; 4],
    pub border_strong: [f64; 4],
    pub border: [f64; 4],
    pub accent: [f64; 4],
    pub text: [f64; 4],
    pub text_muted: [f64; 4],
    pub text_disabled: [f64; 4],
    pub bar_text_strong: [f64; 4],
    pub danger_normal: [f64; 4],
    pub danger_selected: [f64; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalPopupPaintPanel {
    pub row_start: u64,
    pub row_count: u64,
    pub selected: i64,
    pub rect: [f64; 4],
    pub body: [f64; 4],
    pub up: [f64; 4],
    pub down: [f64; 4],
    pub offset: f64,
    pub max_scroll: f64,
    pub title_off: u32,
    pub title_len: u32,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalPopupPaintRow {
    pub rect: [f64; 4],
    pub shortcut_width: f64,
    pub label_off: u32,
    pub label_len: u32,
    pub shortcut_off: u32,
    pub shortcut_len: u32,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalPopupPaintItem {
    pub kind: u32,
    pub panel_index: u32,
    pub row_index: i64,
    pub rect: [f64; 4],
    pub origin: [f64; 2],
    pub font_size: f64,
    pub radius: f64,
    pub color: [f64; 4],
    pub border_color: [f64; 4],
    pub text_off: u32,
    pub text_len: u32,
}

#[inline]
fn is_aligned<T>(ptr: *const T) -> bool {
    (ptr as usize).is_multiple_of(std::mem::align_of::<T>())
}

#[inline]
fn slice_byte_range<T>(ptr: *const T, count: usize) -> Option<Option<(usize, usize)>> {
    if count == 0 {
        return Some(None);
    }
    if ptr.is_null() || !is_aligned(ptr) {
        return None;
    }
    let bytes = count.checked_mul(std::mem::size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some(Some((start, end)))
}

#[inline]
fn single_byte_range<T>(ptr: *const T) -> Option<(usize, usize)> {
    if ptr.is_null() || !is_aligned(ptr) {
        return None;
    }
    let start = ptr as usize;
    let end = start.checked_add(std::mem::size_of::<T>())?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

fn any_overlap(ranges: &[Option<(usize, usize)>]) -> bool {
    for i in 0..ranges.len() {
        let Some(a) = ranges[i] else { continue };
        for b in ranges[i + 1..].iter().flatten() {
            if ranges_overlap(a, *b) {
                return true;
            }
        }
    }
    false
}

fn decode_utf8_span(strings: &[u8], off: u32, len: u32) -> Result<&str, UiError> {
    let start = off as usize;
    let length = len as usize;
    let end = start.checked_add(length).ok_or(UiError::InvalidArgument)?;
    if end > strings.len() {
        return Err(UiError::InvalidArgument);
    }
    let slice = &strings[start..end];
    if slice.contains(&0) {
        return Err(UiError::InvalidUtf8);
    }
    std::str::from_utf8(slice).map_err(|_| UiError::InvalidUtf8)
}

/// Decode ABI rows (flags + string spans) into typed presentations.
pub(crate) fn parse_rows(
    raw_rows: &[NarwhalPopupPaintRow],
    raw_strings: &[u8],
) -> Result<Vec<RowPresentation>, UiError> {
    let mut parsed_rows = Vec::with_capacity(raw_rows.len());
    for rr in raw_rows {
        if (rr.flags & !VALID_ROW_FLAGS) != 0 || rr.reserved != 0 {
            return Err(UiError::InvalidArgument);
        }
        let label = decode_utf8_span(raw_strings, rr.label_off, rr.label_len)?;
        let shortcut = decode_utf8_span(raw_strings, rr.shortcut_off, rr.shortcut_len)?;
        if !rr.shortcut_width.is_finite() || !(0.0..=MAX_COORD).contains(&rr.shortcut_width) {
            return Err(UiError::InvalidArgument);
        }
        parsed_rows.push(RowPresentation {
            label: label.to_owned(),
            shortcut: shortcut.to_owned(),
            shortcut_width: rr.shortcut_width,
            separator: (rr.flags & ROW_FLAG_SEPARATOR) != 0,
            enabled: (rr.flags & ROW_FLAG_ENABLED) != 0,
            has_children: (rr.flags & ROW_FLAG_HAS_CHILDREN) != 0,
            has_action: (rr.flags & ROW_FLAG_HAS_ACTION) != 0,
            danger: (rr.flags & ROW_FLAG_DANGER) != 0,
            checked: (rr.flags & ROW_FLAG_CHECKED) != 0,
        });
    }
    Ok(parsed_rows)
}

pub(crate) fn status_of(err: UiError) -> u32 {
    map_error(err)
}

fn map_error(err: UiError) -> u32 {
    match err {
        UiError::StaleRevision => STATUS_ERR_STALE,
        UiError::CapacityExceeded | UiError::Overflow => STATUS_ERR_BOUND,
        UiError::InvalidArgument
        | UiError::NonFiniteInput
        | UiError::InvalidUtf8
        | UiError::UnsupportedVariant
        | UiError::MetricFailure
        | UiError::DrawListFailed => STATUS_ERR_ARG,
    }
}

#[no_mangle]
pub extern "C" fn narwhal_ui_popup_paint_abi() -> u32 {
    1
}

/// Compute exact open-interval intersection of two `[x0, y0, x1, y1]` rectangles.
///
/// Status: `0` OK (`*out_nonempty` is 1 and `out_rect` has the intersection, or 0 and
/// `out_rect` is zeroed), `1` ERR_ARG (null/unaligned/overlapping/non-finite; zero writes).
///
/// # Safety
/// `a`, `b`, and `out_rect` must point to 4 contiguous aligned `f64` values;
/// `out_nonempty` must point to one aligned `u32`. All output ranges must be
/// pairwise non-overlapping with inputs and each other.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_popup_rect_intersect(
    a: *const f64,
    b: *const f64,
    out_rect: *mut f64,
    out_nonempty: *mut u32,
) -> u32 {
    let (Some(Some(ra)), Some(Some(rb)), Some(Some(ro)), Some(rn)) = (
        slice_byte_range(a, 4),
        slice_byte_range(b, 4),
        slice_byte_range(out_rect, 4),
        single_byte_range(out_nonempty),
    ) else {
        return STATUS_ERR_ARG;
    };
    if ranges_overlap(ra, ro)
        || ranges_overlap(ra, rn)
        || ranges_overlap(rb, ro)
        || ranges_overlap(rb, rn)
        || ranges_overlap(ro, rn)
    {
        return STATUS_ERR_ARG;
    }
    let a_slice = std::slice::from_raw_parts(a, 4);
    let b_slice = std::slice::from_raw_parts(b, 4);
    let a_rect = [a_slice[0], a_slice[1], a_slice[2], a_slice[3]];
    let b_rect = [b_slice[0], b_slice[1], b_slice[2], b_slice[3]];
    match rect_intersection(a_rect, b_rect) {
        Ok(Some(res)) => {
            for (i, v) in res.into_iter().enumerate() {
                std::ptr::write(out_rect.add(i), v);
            }
            std::ptr::write(out_nonempty, 1);
            STATUS_OK
        }
        Ok(None) => {
            for i in 0..4 {
                std::ptr::write(out_rect.add(i), 0.0);
            }
            std::ptr::write(out_nonempty, 0);
            STATUS_OK
        }
        Err(e) => map_error(e),
    }
}

/// Translate `[x0, y0, x1, y1]` by subtracting `[origin_x, origin_y]`.
///
/// Status: `0` OK, `1` ERR_ARG, `4` ERR_BOUND (overflow). Zero writes on error.
///
/// # Safety
/// `rect` and `out_rect` must point to 4 aligned `f64` values; `origin` must point
/// to 2 aligned `f64` values; `out_rect` must not overlap `rect` or `origin`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_popup_region_rect(
    rect: *const f64,
    origin: *const f64,
    out_rect: *mut f64,
) -> u32 {
    let (Some(Some(rr)), Some(Some(ro_in)), Some(Some(ro_out))) = (
        slice_byte_range(rect, 4),
        slice_byte_range(origin, 2),
        slice_byte_range(out_rect, 4),
    ) else {
        return STATUS_ERR_ARG;
    };
    if ranges_overlap(rr, ro_out) || ranges_overlap(ro_in, ro_out) {
        return STATUS_ERR_ARG;
    }
    let r_slice = std::slice::from_raw_parts(rect, 4);
    let o_slice = std::slice::from_raw_parts(origin, 2);
    match region_rect(
        [r_slice[0], r_slice[1], r_slice[2], r_slice[3]],
        [o_slice[0], o_slice[1]],
    ) {
        Ok(res) => {
            for (i, v) in res.into_iter().enumerate() {
                std::ptr::write(out_rect.add(i), v);
            }
            STATUS_OK
        }
        Err(e) => map_error(e),
    }
}

/// Compute read-only union `[x, y, width, height]` of valid `WINDOW` regions.
///
/// Status: `0` OK (`*out_nonempty` is 1 and `out_rect` holds `[x, y, w, h]`, or 0 and
/// `out_rect` is zeroed), `1` ERR_ARG, `4` ERR_BOUND. Zero writes on error.
///
/// # Safety
/// When `region_count > 0`, `regions` must be aligned and readable for `region_count`
/// `NarwhalWorkspaceRegion` entries. `out_rect` (4 `f64`) and `out_nonempty` (1 `u32`)
/// must be aligned, writable, and pairwise non-overlapping with `regions` and each other.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_workspace_bounds(
    regions: *const NarwhalWorkspaceRegion,
    region_count: usize,
    out_rect: *mut f64,
    out_nonempty: *mut u32,
) -> u32 {
    if region_count > MAX_WORKSPACE_REGIONS {
        return STATUS_ERR_BOUND;
    }
    let (Some(r_range), Some(Some(ro)), Some(rn)) = (
        slice_byte_range(regions, region_count),
        slice_byte_range(out_rect, 4),
        single_byte_range(out_nonempty),
    ) else {
        return STATUS_ERR_ARG;
    };
    if any_overlap(&[r_range, Some(ro), Some(rn)]) {
        return STATUS_ERR_ARG;
    }
    let raw = if region_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(regions, region_count)
    };
    let mut parsed = Vec::with_capacity(raw.len());
    for item in raw {
        if item.is_window > 1 || item.reserved != 0 {
            return STATUS_ERR_ARG;
        }
        parsed.push(WorkspaceRegion {
            x: item.x,
            y: item.y,
            width: item.width,
            height: item.height,
            is_window: item.is_window != 0,
        });
    }
    match workspace_bounds(&parsed) {
        Ok(Some(res)) => {
            for (i, v) in res.into_iter().enumerate() {
                std::ptr::write(out_rect.add(i), v);
            }
            std::ptr::write(out_nonempty, 1);
            STATUS_OK
        }
        Ok(None) => {
            for i in 0..4 {
                std::ptr::write(out_rect.add(i), 0.0);
            }
            std::ptr::write(out_nonempty, 0);
            STATUS_OK
        }
        Err(e) => map_error(e),
    }
}

/// Build an immutable region-local popup paint snapshot across the C ABI.
///
/// Sizing query: pass `out_items = NULL, item_capacity = 0, out_text = NULL, text_capacity = 0`
/// (returns status `3` with needed counts in `*out_item_count` and `*out_text_bytes`).
/// Short output capacity returns status `3`, writes needed counts, and leaves `out_items`
/// and `out_text` completely untouched (zero partial snapshot).
/// Any other error (`1` ARG, `2` STALE, `4` BOUND) performs zero writes to all outputs.
///
/// # Safety
/// All non-empty input/output buffers and required scalar pointers must be valid,
/// aligned, and pairwise non-overlapping for the duration of the call.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_popup_paint_snapshot(
    request: *const NarwhalPopupPaintRequest,
    request_bytes: usize,
    panels: *const NarwhalPopupPaintPanel,
    panel_count: usize,
    rows: *const NarwhalPopupPaintRow,
    row_count: usize,
    strings: *const u8,
    strings_len: usize,
    out_items: *mut NarwhalPopupPaintItem,
    item_capacity: usize,
    out_item_count: *mut usize,
    out_text: *mut u8,
    text_capacity: usize,
    out_text_bytes: *mut usize,
) -> u32 {
    if request_bytes != std::mem::size_of::<NarwhalPopupPaintRequest>() {
        return STATUS_ERR_ARG;
    }
    if panel_count > MAX_PANELS
        || row_count > MAX_ROWS
        || strings_len > MAX_STRINGS_BYTES
        || item_capacity > MAX_ITEMS
        || text_capacity > MAX_TEXT_BYTES
    {
        return STATUS_ERR_BOUND;
    }

    let (
        Some(req_r),
        Some(pan_r),
        Some(row_r),
        Some(str_r),
        Some(oit_r),
        Some(oic_r),
        Some(otx_r),
        Some(otb_r),
    ) = (
        single_byte_range(request),
        slice_byte_range(panels, panel_count),
        slice_byte_range(rows, row_count),
        slice_byte_range(strings, strings_len),
        slice_byte_range(out_items, item_capacity),
        single_byte_range(out_item_count),
        slice_byte_range(out_text, text_capacity),
        single_byte_range(out_text_bytes),
    )
    else {
        return STATUS_ERR_ARG;
    };

    if any_overlap(&[
        Some(req_r),
        pan_r,
        row_r,
        str_r,
        oit_r,
        Some(oic_r),
        otx_r,
        Some(otb_r),
    ]) {
        return STATUS_ERR_ARG;
    }

    let req = std::ptr::read(request);
    let raw_panels = if panel_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(panels, panel_count)
    };
    let raw_rows = if row_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(rows, row_count)
    };
    let raw_strings = if strings_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(strings, strings_len)
    };

    let Ok(parsed_rows) = parse_rows(raw_rows, raw_strings) else {
        return STATUS_ERR_ARG;
    };

    let mut parsed_panels = Vec::with_capacity(raw_panels.len());
    let mut parsed_titles = Vec::with_capacity(raw_panels.len());
    for rp in raw_panels {
        if (rp.flags & !VALID_PANEL_FLAGS) != 0 || rp.reserved != 0 {
            return STATUS_ERR_ARG;
        }
        if rp.row_start > raw_rows.len() as u64
            || rp.row_count > (raw_rows.len() as u64 - rp.row_start)
        {
            return STATUS_ERR_ARG;
        }
        let start = rp.row_start as usize;
        let count = rp.row_count as usize;
        if rp.selected < -1 || rp.selected >= count as i64 {
            return STATUS_ERR_ARG;
        }
        let Ok(title) = decode_utf8_span(raw_strings, rp.title_off, rp.title_len) else {
            return STATUS_ERR_ARG;
        };
        let row_rects: Vec<Rect> = raw_rows[start..start + count]
            .iter()
            .map(|r| r.rect)
            .collect();
        parsed_panels.push(Panel {
            start,
            count,
            parent: None,
            selected: if rp.selected < 0 {
                None
            } else {
                Some(rp.selected as usize)
            },
            offset: rp.offset,
            rect: rp.rect,
            body: rp.body,
            rows: row_rects,
            max_scroll: rp.max_scroll,
            up: ((rp.flags & PANEL_FLAG_HAS_UP) != 0).then_some(rp.up),
            down: ((rp.flags & PANEL_FLAG_HAS_DOWN) != 0).then_some(rp.down),
            width: rp.rect[2] - rp.rect[0],
        });
        parsed_titles.push(title);
    }

    let theme = PopupTheme {
        menu_bg: req.menu_bg,
        border_strong: req.border_strong,
        border: req.border,
        accent: req.accent,
        text: req.text,
        text_muted: req.text_muted,
        text_disabled: req.text_disabled,
        bar_text_strong: req.bar_text_strong,
        danger_normal: req.danger_normal,
        danger_selected: req.danger_selected,
        chip_radius: req.chip_radius,
    };

    let snapshot = match popup_paint_snapshot(
        &parsed_panels,
        &parsed_titles,
        &parsed_rows,
        req.region_bounds,
        req.scale,
        &theme,
        req.layout_revision,
        req.expected_layout_revision,
        req.window_id,
    ) {
        Ok(s) => s,
        Err(e) => return map_error(e),
    };

    write_items(
        &snapshot,
        out_items,
        item_capacity,
        out_item_count,
        out_text,
        text_capacity,
        out_text_bytes,
    )
}

/// Write a snapshot's items and text arena to caller buffers (sizes always written;
/// `STATUS_ERR_SHORT` leaves both buffers untouched).
///
/// # Safety
/// Output pointers must be valid for the given capacities and non-overlapping.
pub(crate) unsafe fn write_items(
    snapshot: &PopupPaintSnapshot,
    out_items: *mut NarwhalPopupPaintItem,
    item_capacity: usize,
    out_item_count: *mut usize,
    out_text: *mut u8,
    text_capacity: usize,
    out_text_bytes: *mut usize,
) -> u32 {
    let mut abi_items = Vec::with_capacity(snapshot.items.len());
    let mut text_arena: Vec<u8> = Vec::new();
    for item in &snapshot.items {
        let bytes = item.text.as_bytes();
        let Some(new_len) = text_arena.len().checked_add(bytes.len()) else {
            return STATUS_ERR_BOUND;
        };
        if new_len > MAX_TEXT_BYTES || new_len > u32::MAX as usize {
            return STATUS_ERR_BOUND;
        }
        let text_off = text_arena.len() as u32;
        let text_len = bytes.len() as u32;
        text_arena.extend_from_slice(bytes);
        abi_items.push(NarwhalPopupPaintItem {
            kind: item.kind.as_u32(),
            panel_index: item.panel_index as u32,
            row_index: item.row_index.map_or(-1, |i| i as i64),
            rect: item.rect,
            origin: item.origin,
            font_size: item.font_size,
            radius: item.radius,
            color: item.color,
            border_color: item.border_color,
            text_off,
            text_len,
        });
    }

    let needed_items = abi_items.len();
    let needed_text = text_arena.len();
    std::ptr::write(out_item_count, needed_items);
    std::ptr::write(out_text_bytes, needed_text);

    if item_capacity < needed_items || text_capacity < needed_text {
        // Atomic refusal: leave out_items and out_text completely untouched.
        return STATUS_ERR_SHORT;
    }

    if needed_items > 0 {
        std::ptr::copy_nonoverlapping(abi_items.as_ptr(), out_items, needed_items);
    }
    if needed_text > 0 {
        std::ptr::copy_nonoverlapping(text_arena.as_ptr(), out_text, needed_text);
    }
    STATUS_OK
}
