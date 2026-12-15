//! Right-dock tab strip, Display panel boxes and their hit tests (OURS ABI 1, A4 #2).
//!
//! GPL-3.0-or-later.
//!
//! Owns what used to be `narwhal3d/rightpanel.py` `layout`, `hit_tab`,
//! `display_panel_layout` and `display_panel_hit`, and the box test behind
//! `ui.properties_details_button_at`. Metrics (strip width, tab pitch, Display pad,
//! label/row height, gap) stay host configuration because `uiscale` rescales them;
//! they arrive as inputs. Region coordinates: origin bottom-left, y up. Error policy
//! is OURS: non-finite input or a bad pointer fails closed without partial output.

pub const STATUS_OK: u32 = 0;
pub const STATUS_ERR_ARG: u32 = 1;
pub const STATUS_ERR_SHORT: u32 = 3;

/// Most tabs a dock layout reports (the product has six).
pub const MAX_TABS: usize = 16;
/// Display panel label rows, in order: "Apply to", "Display mode", "Viewports".
pub const DISPLAY_LABELS: usize = 3;

pub type Box4 = [f64; 4];

/// Band boxes: caption row, tab rail, one box per tab that fits, and the body.
#[derive(Clone, Debug, PartialEq)]
pub struct DockLayout {
    pub title: Box4,
    pub strip: Box4,
    pub tabs: Vec<Box4>,
    pub body: Box4,
}

/// Lays the band out. `width`, `height` and `title_h` are truncated to whole pixels
/// (and clamped to at least 0, the title to at most the height) as the retired
/// Python did; tabs that would cross the band's bottom are dropped.
pub fn dock_layout(
    width: f64,
    height: f64,
    title_h: f64,
    strip_w: f64,
    pitch: f64,
    tab_count: usize,
) -> DockLayout {
    let width = width.trunc().max(0.0);
    let height = height.trunc().max(0.0);
    let title_h = title_h.trunc().max(0.0).min(height);
    let top = height;
    let strip_x1 = width.min(strip_w);
    let strip_top = top - title_h;
    let mut tabs = Vec::new();
    for i in 0..tab_count.min(MAX_TABS) {
        let y1 = strip_top - i as f64 * pitch;
        let y0 = y1 - pitch;
        if y0 < 0.0 {
            break;
        }
        tabs.push([0.0, y0, strip_x1, y1]);
    }
    DockLayout {
        title: [0.0, top - title_h, width, top],
        strip: [0.0, 0.0, strip_x1, strip_top],
        tabs,
        body: [strip_x1, 0.0, width, strip_top],
    }
}

/// Index of the first box containing `(x, y)`. Half-open (`x0 <= x < x1`) unless
/// `closed`, which includes the far edges (the Properties Details button).
pub fn hit_box(x: f64, y: f64, boxes: &[Box4], closed: bool) -> Option<usize> {
    boxes.iter().position(|b| {
        if closed {
            b[0] <= x && x <= b[2] && b[1] <= y && y <= b[3]
        } else {
            b[0] <= x && x < b[2] && b[1] <= y && y < b[3]
        }
    })
}

/// Display panel metrics (logical pixels already scaled by the host).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayMetrics {
    pub pad: f64,
    pub label_h: f64,
    pub row_h: f64,
    pub gap: f64,
}

/// Display panel boxes. `modes[i]` and `viewports[i]` belong to the i-th name the
/// host passed; a short body truncates both lists.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayLayout {
    pub labels: [Box4; DISPLAY_LABELS],
    pub scope: Vec<Box4>,
    pub modes: Vec<Box4>,
    pub viewports: Vec<Box4>,
}

/// Responsive Display panel layout: the Active/All scope pair, mode buttons that
/// wrap (never clip) at a minimum width of `row_h * 76 / 30`, and one row per
/// viewport, top-down inside `body`.
pub fn display_layout(
    body: Box4,
    viewport_count: usize,
    mode_count: usize,
    m: &DisplayMetrics,
) -> DisplayLayout {
    let [bx0, by0, bx1, by1] = body;
    let x0 = bx0 + m.pad;
    let x1 = (bx0 + m.pad).max(bx1 - m.pad);
    let width = (x1 - x0).max(0.0);
    let mut y = by1 - m.pad;
    let mut labels = [[0.0; 4]; DISPLAY_LABELS];
    let mut label = |slot: usize, y: &mut f64| {
        let y0 = by0.max(*y - m.label_h);
        labels[slot] = [x0, y0, x1, *y];
        *y = y0;
    };
    let row = |y: &mut f64| -> Option<(f64, f64)> {
        let y1 = *y;
        let y0 = y1 - m.row_h;
        if width <= 0.0 || y0 < by0 {
            return None;
        }
        *y = y0 - m.gap;
        Some((y0, y1))
    };
    label(0, &mut y);
    let mut scope = Vec::new();
    let (scope_y1, scope_y0) = (y, y - m.row_h);
    if width > m.gap && scope_y0 >= by0 {
        let mid = x0 + (width - m.gap) * 0.5;
        scope = vec![
            [x0, scope_y0, mid, scope_y1],
            [mid + m.gap, scope_y0, x1, scope_y1],
        ];
        y = scope_y0 - m.gap;
    }
    label(1, &mut y);
    let mut modes = Vec::new();
    let minimum = m.row_h * (76.0 / 30.0);
    let fit = ((width + m.gap) / (minimum + m.gap)).floor();
    let columns = (if fit.is_finite() && fit >= 1.0 {
        fit as usize
    } else {
        1
    })
    .min(mode_count.max(1));
    let cell_w = ((width - m.gap * (columns as f64 - 1.0)) / columns as f64).max(0.0);
    let mut start = 0;
    while start < mode_count {
        let Some((ry0, ry1)) = row(&mut y) else { break };
        for index in 0..columns.min(mode_count - start) {
            let left = x0 + index as f64 * (cell_w + m.gap);
            modes.push([left, ry0, left + cell_w, ry1]);
        }
        start += columns;
    }
    label(2, &mut y);
    let mut viewports = Vec::new();
    for _ in 0..viewport_count {
        match row(&mut y) {
            Some((ry0, ry1)) => viewports.push([x0, ry0, x1, ry1]),
            None => continue,
        }
    }
    DisplayLayout {
        labels,
        scope,
        modes,
        viewports,
    }
}

// ---------------------------------------------------------------------------
// C ABI
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NarwhalRightDockLayoutInput {
    pub width: f64,
    pub height: f64,
    pub title_h: f64,
    pub strip_w: f64,
    pub pitch: f64,
    pub tab_count: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalRightDockLayout {
    pub title: Box4,
    pub strip: Box4,
    pub body: Box4,
    pub tab_count: u32,
    pub reserved: u32,
    pub tabs: [Box4; MAX_TABS],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NarwhalDisplayLayoutInput {
    pub body: Box4,
    pub pad: f64,
    pub label_h: f64,
    pub row_h: f64,
    pub gap: f64,
    pub viewport_count: u32,
    pub mode_count: u32,
}

/// Fixed part of the Display layout; mode and viewport boxes go to caller arrays.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalDisplayLayout {
    pub labels: [Box4; DISPLAY_LABELS],
    pub scope: [Box4; 2],
    pub scope_count: u32,
    pub mode_count: u32,
    pub viewport_count: u32,
    pub reserved: u32,
}

fn finite(values: &[f64]) -> bool {
    values.iter().all(|v| v.is_finite())
}

#[no_mangle]
pub extern "C" fn narwhal_ui_right_dock_abi() -> u32 {
    1
}

/// # Safety
/// `input` and `out` must be valid pointers.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_right_dock_layout(
    input: *const NarwhalRightDockLayoutInput,
    out: *mut NarwhalRightDockLayout,
) -> u32 {
    if input.is_null() || out.is_null() {
        return STATUS_ERR_ARG;
    }
    let i = &*input;
    if !finite(&[i.width, i.height, i.title_h, i.strip_w, i.pitch])
        || i.pitch <= 0.0
        || i.tab_count as usize > MAX_TABS
    {
        return STATUS_ERR_ARG;
    }
    let lay = dock_layout(
        i.width,
        i.height,
        i.title_h,
        i.strip_w,
        i.pitch,
        i.tab_count as usize,
    );
    let mut rec = NarwhalRightDockLayout {
        title: lay.title,
        strip: lay.strip,
        body: lay.body,
        tab_count: lay.tabs.len() as u32,
        ..Default::default()
    };
    rec.tabs[..lay.tabs.len()].copy_from_slice(&lay.tabs);
    *out = rec;
    STATUS_OK
}

/// First of `count` boxes (4 doubles each) containing `(x, y)`, or -1.
///
/// # Safety
/// `boxes` must hold `4 * count` doubles; `out_index` must be valid.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_right_dock_hit(
    x: f64,
    y: f64,
    boxes: *const f64,
    count: u64,
    closed: u32,
    out_index: *mut i64,
) -> u32 {
    if out_index.is_null() || (count > 0 && boxes.is_null()) || count > 1 << 20 || closed > 1 {
        return STATUS_ERR_ARG;
    }
    let flat = if count == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(boxes, count as usize * 4)
    };
    if !finite(flat) || !finite(&[x, y]) {
        return STATUS_ERR_ARG;
    }
    let list: Vec<Box4> = flat
        .chunks_exact(4)
        .map(|c| [c[0], c[1], c[2], c[3]])
        .collect();
    *out_index = hit_box(x, y, &list, closed == 1).map_or(-1, |i| i as i64);
    STATUS_OK
}

/// Writes the Display layout; `modes` / `viewports` receive 4 doubles per box and
/// must hold `mode_count` / `viewport_count` boxes.
///
/// # Safety
/// All pointers must be valid for the documented element counts.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_display_panel_layout(
    input: *const NarwhalDisplayLayoutInput,
    out: *mut NarwhalDisplayLayout,
    modes: *mut f64,
    viewports: *mut f64,
) -> u32 {
    if input.is_null() || out.is_null() {
        return STATUS_ERR_ARG;
    }
    let i = &*input;
    if !finite(&i.body)
        || !finite(&[i.pad, i.label_h, i.row_h, i.gap])
        || i.row_h <= 0.0
        || i.gap < 0.0
        || i.mode_count > 4096
        || i.viewport_count > 4096
        || (i.mode_count > 0 && modes.is_null())
        || (i.viewport_count > 0 && viewports.is_null())
    {
        return STATUS_ERR_ARG;
    }
    let lay = display_layout(
        i.body,
        i.viewport_count as usize,
        i.mode_count as usize,
        &DisplayMetrics {
            pad: i.pad,
            label_h: i.label_h,
            row_h: i.row_h,
            gap: i.gap,
        },
    );
    let mut rec = NarwhalDisplayLayout {
        labels: lay.labels,
        scope_count: lay.scope.len() as u32,
        mode_count: lay.modes.len() as u32,
        viewport_count: lay.viewports.len() as u32,
        ..Default::default()
    };
    rec.scope[..lay.scope.len()].copy_from_slice(&lay.scope);
    for (dst, list) in [(modes, &lay.modes), (viewports, &lay.viewports)] {
        for (n, b) in list.iter().enumerate() {
            for (k, v) in b.iter().enumerate() {
                *dst.add(n * 4 + k) = *v;
            }
        }
    }
    *out = rec;
    STATUS_OK
}
