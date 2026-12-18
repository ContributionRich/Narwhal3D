//! Bounded completion popup layout and immutable revisioned draw/hit-test snapshots (#212).
//!
//! Rust computes all completion popup geometry once per published revision and stores it
//! in an immutable `CompletionSnapshot`. Both drawing (`read`) and pointer hit testing
//! (`hit`) consume that exact same snapshot, guaranteeing draw/hit identity.
//!
//! Host text measurements remain explicit caller-supplied widths until font-metric
//! qualification (#213 / S11) is complete.

/// Resource limits (OURS).
pub const MAX_COMPLETIONS: usize = 4096;
pub const MAX_COORD: f64 = 1e12;
pub const MAX_SCALE: f64 = 1e6;

/// Request flags.
pub const REQ_SCALE_METRICS: u32 = 1 << 0;
pub const REQ_AUTO_WIDTH: u32 = 1 << 1;
pub const REQ_CLAMP_X: u32 = 1 << 2;
pub const REQ_CLAMP_HIGHLIGHT: u32 = 1 << 3;
pub const REQ_FLAG_MASK: u32 =
    REQ_SCALE_METRICS | REQ_AUTO_WIDTH | REQ_CLAMP_X | REQ_CLAMP_HIGHLIGHT;

/// Completion entry input flags.
pub const COMP_CLICKABLE: u32 = 1 << 0;
pub const COMP_FLAG_MASK: u32 = COMP_CLICKABLE;

/// Draw/hit item kinds.
pub const ITEM_CLIP_FRAME: u32 = 0;
pub const ITEM_BACKDROP: u32 = 1;
pub const ITEM_ROW: u32 = 2;

/// Draw/hit item flags.
pub const ITEM_FLAG_CLICKABLE: u32 = 1 << 0;
pub const ITEM_FLAG_CLIPPED: u32 = 1 << 1;
pub const ITEM_FLAG_HIGHLIGHTED: u32 = 1 << 2;

/// Hit kinds.
pub const HIT_OUTSIDE: u32 = 0;
pub const HIT_BACKDROP: u32 = 1;
pub const HIT_DIVIDER: u32 = 2;
pub const HIT_ROW: u32 = 3;

pub type Rect = [f64; 4];

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CompletionEntryInput {
    pub label_width: f64,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CompletionLayoutParams {
    pub flags: u32,
    pub anchor_x: f64,
    pub anchor_y: f64,
    pub bounds_x: f64,
    pub bounds_y: f64,
    pub bounds_width: f64,
    pub bounds_height: f64,
    pub scale: f64,
    pub line_h: f64,
    pub pad_x: f64,
    pub pad_y: f64,
    pub min_width: f64,
    pub max_width: f64,
    pub max_rows: u64,
    pub scroll_offset: u64,
    pub highlighted_index: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CompletionDrawItem {
    pub kind: u32,
    pub flags: u32,
    pub index: i64,
    pub rect: Rect,
    pub unclipped_rect: Rect,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CompletionHitResult {
    pub kind: u32,
    pub flags: u32,
    pub index: i64,
    pub item_index: u64,
    pub rect: Rect,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompletionSnapshot {
    pub revision: u64,
    pub max_rows_fit: u64,
    pub visible_rows: u64,
    pub scroll_offset: u64,
    pub max_scroll: u64,
    pub highlighted_index: i64,
    pub popup_rect: Rect,
    pub clip_rect: Rect,
    pub effective_width: f64,
    pub effective_line_h: f64,
    pub effective_scale: f64,
    pub effective_pad_x: f64,
    pub effective_pad_y: f64,
    pub items: Vec<CompletionDrawItem>,
}

fn signed_bounded(v: f64, limit: f64) -> bool {
    v.is_finite() && v.abs() <= limit
}

fn nonneg_bounded(v: f64, limit: f64) -> bool {
    v.is_finite() && v >= 0.0 && v <= limit
}

fn pos_bounded(v: f64, limit: f64) -> bool {
    v.is_finite() && v > 0.0 && v <= limit
}

pub fn rect_contains(r: Rect, x: f64, y: f64) -> bool {
    r[0] <= x && x < r[2] && r[1] <= y && y < r[3]
}

fn rect_intersect(a: Rect, b: Rect) -> Option<Rect> {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = a[2].min(b[2]);
    let y1 = a[3].min(b[3]);
    if x1 > x0 && y1 > y0 {
        Some([x0, y0, x1, y1])
    } else {
        None
    }
}

fn is_clipped(clipped: Rect, unclipped: Rect) -> bool {
    clipped[0] > unclipped[0]
        || clipped[1] > unclipped[1]
        || clipped[2] < unclipped[2]
        || clipped[3] < unclipped[3]
}

/// Validate all completion popup layout parameters and explicit host-measured entries.
/// Returns `Ok(())` or `Err(status)` (`1` = argument error, `3` = resource bound).
pub fn validate_inputs(
    params: &CompletionLayoutParams,
    entries: &[CompletionEntryInput],
) -> Result<(), u32> {
    if entries.len() > MAX_COMPLETIONS || params.max_rows > MAX_COMPLETIONS as u64 {
        return Err(3);
    }
    if params.flags & !REQ_FLAG_MASK != 0 {
        return Err(1);
    }
    if !signed_bounded(params.anchor_x, MAX_COORD)
        || !signed_bounded(params.anchor_y, MAX_COORD)
        || !signed_bounded(params.bounds_x, MAX_COORD)
        || !signed_bounded(params.bounds_y, MAX_COORD)
        || !nonneg_bounded(params.bounds_width, MAX_COORD)
        || !nonneg_bounded(params.bounds_height, MAX_COORD)
        || !pos_bounded(params.scale, MAX_SCALE)
        || !pos_bounded(params.line_h, MAX_SCALE)
        || !nonneg_bounded(params.pad_x, MAX_SCALE)
        || !nonneg_bounded(params.pad_y, MAX_SCALE)
        || !nonneg_bounded(params.min_width, MAX_COORD)
        || !nonneg_bounded(params.max_width, MAX_COORD)
    {
        return Err(1);
    }
    if params.max_width > 0.0 && params.max_width < params.min_width {
        return Err(1);
    }
    for entry in entries {
        if !nonneg_bounded(entry.label_width, MAX_COORD)
            || entry.flags & !COMP_FLAG_MASK != 0
            || entry.reserved != 0
        {
            return Err(1);
        }
    }
    Ok(())
}

/// Build an immutable completion popup layout snapshot for `revision`.
///
/// The resulting `items` vector is the single source of truth for both
/// rendering (`read`) and pointer hit testing (`hit`).
pub fn build_snapshot(
    revision: u64,
    params: &CompletionLayoutParams,
    entries: &[CompletionEntryInput],
) -> CompletionSnapshot {
    let scale_metrics = params.flags & REQ_SCALE_METRICS != 0;
    let eff_line_h = if scale_metrics {
        (params.line_h * params.scale).round().max(1.0)
    } else {
        params.line_h
    };
    let eff_pad_x = if scale_metrics {
        (params.pad_x * params.scale).round().max(0.0)
    } else {
        params.pad_x
    };
    let eff_pad_y = if scale_metrics {
        (params.pad_y * params.scale).round().max(0.0)
    } else {
        params.pad_y
    };
    let eff_min_width = if scale_metrics {
        (params.min_width * params.scale).round().max(0.0)
    } else {
        params.min_width
    };
    let eff_max_width = if params.max_width > 0.0 {
        Some(if scale_metrics {
            (params.max_width * params.scale).round().max(0.0)
        } else {
            params.max_width
        })
    } else {
        None
    };

    let mut eff_width = eff_min_width;
    if params.flags & REQ_AUTO_WIDTH != 0 {
        let mut max_label = 0.0f64;
        for entry in entries {
            if entry.flags & COMP_CLICKABLE != 0 {
                max_label = max_label.max(entry.label_width);
            }
        }
        eff_width = eff_width.max(max_label + eff_pad_x * 2.0);
    }
    if let Some(cap) = eff_max_width {
        eff_width = eff_width.min(cap);
    }

    let clip_rect: Rect = [
        params.bounds_x,
        params.bounds_y,
        params.bounds_x + params.bounds_width,
        params.bounds_y + params.bounds_height,
    ];

    let mut popup_x0 = params.anchor_x;
    if params.flags & REQ_CLAMP_X != 0 && eff_width > 0.0 && params.bounds_width > 0.0 {
        let max_x0 = (clip_rect[2] - eff_width).max(clip_rect[0]);
        popup_x0 = popup_x0.clamp(clip_rect[0], max_x0);
    }

    let horiz_visible =
        eff_width > 0.0 && popup_x0.max(clip_rect[0]) < (popup_x0 + eff_width).min(clip_rect[2]);
    let visible_top = params.anchor_y.min(clip_rect[3]);
    let usable_h = if params.bounds_height > 0.0 && visible_top > clip_rect[1] {
        (visible_top - clip_rect[1]).max(0.0)
    } else {
        0.0
    };
    let capacity = if horiz_visible {
        (usable_h / eff_line_h).floor() as u64
    } else {
        0
    };
    let max_rows_fit = capacity.min(params.max_rows);

    let total = entries.len() as u64;
    let (scroll_offset, max_scroll, mut vis_len) = if total == 0 || max_rows_fit == 0 {
        (0, 0, 0usize)
    } else {
        let max_s = total.saturating_sub(max_rows_fit);
        let scroll = params.scroll_offset.min(max_s);
        let avail = (total - scroll).min(max_rows_fit) as usize;
        (scroll, max_s, avail)
    };

    let start = scroll_offset as usize;
    while vis_len > 0 && (entries[start + vis_len - 1].flags & COMP_CLICKABLE == 0) {
        vis_len -= 1;
    }

    let mut items = Vec::with_capacity(if vis_len > 0 { 2 + vis_len } else { 1 });
    items.push(CompletionDrawItem {
        kind: ITEM_CLIP_FRAME,
        flags: 0,
        index: -1,
        rect: clip_rect,
        unclipped_rect: clip_rect,
    });

    let mut popup_rect: Rect = [0.0; 4];
    let mut emitted_rows: Vec<(usize, CompletionEntryInput, Rect, Rect)> = Vec::new();

    if vis_len > 0 {
        let backdrop_unclipped: Rect = [
            popup_x0,
            params.anchor_y - (vis_len as f64) * eff_line_h,
            popup_x0 + eff_width,
            params.anchor_y,
        ];
        if let Some(backdrop_clipped) = rect_intersect(backdrop_unclipped, clip_rect) {
            for (i, &entry) in entries.iter().skip(start).take(vis_len).enumerate() {
                let entry_idx = start + i;
                let ry1 = params.anchor_y - (i as f64) * eff_line_h;
                let ry0 = params.anchor_y - ((i + 1) as f64) * eff_line_h;
                let row_unclipped: Rect = [popup_x0, ry0, popup_x0 + eff_width, ry1];
                if let Some(row_clipped) = rect_intersect(row_unclipped, clip_rect) {
                    emitted_rows.push((entry_idx, entry, row_clipped, row_unclipped));
                }
            }

            if !emitted_rows.is_empty() {
                popup_rect = backdrop_clipped;
                let mut bflags = 0;
                if is_clipped(backdrop_clipped, backdrop_unclipped) {
                    bflags |= ITEM_FLAG_CLIPPED;
                }
                items.push(CompletionDrawItem {
                    kind: ITEM_BACKDROP,
                    flags: bflags,
                    index: -1,
                    rect: backdrop_clipped,
                    unclipped_rect: backdrop_unclipped,
                });
            }
        }
    }

    let resolved_highlight: i64 = if emitted_rows.is_empty() {
        -1
    } else if params.flags & REQ_CLAMP_HIGHLIGHT != 0 {
        let pos = match emitted_rows.binary_search_by_key(&params.highlighted_index, |r| r.0 as i64)
        {
            Ok(i) => i,
            Err(i) => i.min(emitted_rows.len() - 1),
        };
        if emitted_rows[pos].1.flags & COMP_CLICKABLE != 0 {
            emitted_rows[pos].0 as i64
        } else if let Some(fwd) = ((pos + 1)..emitted_rows.len())
            .find(|&idx| emitted_rows[idx].1.flags & COMP_CLICKABLE != 0)
        {
            emitted_rows[fwd].0 as i64
        } else if let Some(bwd) = (0..pos)
            .rev()
            .find(|&idx| emitted_rows[idx].1.flags & COMP_CLICKABLE != 0)
        {
            emitted_rows[bwd].0 as i64
        } else {
            -1
        }
    } else if let Some(&(entry_idx, entry, _, _)) = emitted_rows
        .iter()
        .find(|r| r.0 as i64 == params.highlighted_index)
    {
        if entry.flags & COMP_CLICKABLE != 0 {
            entry_idx as i64
        } else {
            -1
        }
    } else {
        -1
    };

    let actual_visible_rows = emitted_rows.len() as u64;
    for (entry_idx, entry, row_clipped, row_unclipped) in emitted_rows {
        let mut rflags = 0;
        if entry.flags & COMP_CLICKABLE != 0 {
            rflags |= ITEM_FLAG_CLICKABLE;
        }
        if resolved_highlight == entry_idx as i64 {
            rflags |= ITEM_FLAG_HIGHLIGHTED;
        }
        if is_clipped(row_clipped, row_unclipped) {
            rflags |= ITEM_FLAG_CLIPPED;
        }
        items.push(CompletionDrawItem {
            kind: ITEM_ROW,
            flags: rflags,
            index: entry_idx as i64,
            rect: row_clipped,
            unclipped_rect: row_unclipped,
        });
    }

    CompletionSnapshot {
        revision,
        max_rows_fit,
        visible_rows: actual_visible_rows,
        scroll_offset,
        max_scroll,
        highlighted_index: resolved_highlight,
        popup_rect,
        clip_rect,
        effective_width: eff_width,
        effective_line_h: eff_line_h,
        effective_scale: params.scale,
        effective_pad_x: eff_pad_x,
        effective_pad_y: eff_pad_y,
        items,
    }
}

impl CompletionSnapshot {
    /// The highlight after one arrow-key step of `delta` rows from entry `from`.
    ///
    /// Walks the drawn `ITEM_ROW`s one at a time and steps over dividers, so the keys
    /// visit exactly the rows that are drawn. Running off either end keeps `from`
    /// (no wrap). A `from` that is not a drawn clickable row starts at the resolved
    /// highlight; an empty popup returns `-1`; `delta == 0` returns `from` unchanged.
    pub fn step(&self, from: i64, delta: i64) -> i64 {
        let rows: Vec<&CompletionDrawItem> =
            self.items.iter().filter(|it| it.kind == ITEM_ROW).collect();
        if rows.is_empty() {
            return -1;
        }
        let start = match rows
            .iter()
            .position(|r| r.index == from && r.flags & ITEM_FLAG_CLICKABLE != 0)
        {
            Some(pos) => pos,
            None => match rows.iter().position(|r| r.index == self.highlighted_index) {
                Some(pos) => pos,
                None => return self.highlighted_index,
            },
        };
        let origin = rows[start].index;
        if delta == 0 {
            return origin;
        }
        let dir: i64 = if delta < 0 { -1 } else { 1 };
        let mut pos = start as i64;
        let mut left = delta.unsigned_abs();
        let mut landed = origin;
        while left > 0 {
            pos += dir;
            if pos < 0 || pos >= rows.len() as i64 {
                return landed;
            }
            let row = rows[pos as usize];
            if row.flags & ITEM_FLAG_CLICKABLE != 0 {
                landed = row.index;
                left -= 1;
            }
        }
        landed
    }

    /// Hit-test `(x, y)` directly against the immutable `items` in this snapshot.
    ///
    /// Priority matches `completion_overlay_at` + backdrop consumption in `ui.py`:
    /// 1. Closed/empty or outside `popup_rect` -> `HIT_OUTSIDE`
    /// 2. Visible `ITEM_ROW` (clickable -> `HIT_ROW`; divider -> `HIT_DIVIDER`)
    /// 3. Inside `popup_rect` (backdrop/padding) -> `HIT_BACKDROP`
    pub fn hit(&self, x: f64, y: f64) -> CompletionHitResult {
        if self.visible_rows == 0 || !rect_contains(self.popup_rect, x, y) {
            return CompletionHitResult {
                kind: HIT_OUTSIDE,
                flags: 0,
                index: -1,
                item_index: u64::MAX,
                rect: [0.0; 4],
            };
        }

        for (idx, item) in self.items.iter().enumerate() {
            if item.kind == ITEM_ROW && rect_contains(item.rect, x, y) {
                if item.flags & ITEM_FLAG_CLICKABLE != 0 {
                    return CompletionHitResult {
                        kind: HIT_ROW,
                        flags: item.flags,
                        index: item.index,
                        item_index: idx as u64,
                        rect: item.rect,
                    };
                }
                return CompletionHitResult {
                    kind: HIT_DIVIDER,
                    flags: item.flags,
                    index: item.index,
                    item_index: idx as u64,
                    rect: item.rect,
                };
            }
        }

        CompletionHitResult {
            kind: HIT_BACKDROP,
            flags: self.items.get(1).map_or(0, |it| it.flags),
            index: -1,
            item_index: 1,
            rect: self.popup_rect,
        }
    }
}
