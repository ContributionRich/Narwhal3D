//! Bounded command-bar layout and immutable revisioned draw/hit-test snapshots (#212).
//!
//! Rust computes all command-bar geometry once per published revision and stores it
//! in an immutable `CmdbarSnapshot`. Both drawing (`read`) and pointer hit testing
//! (`hit`) consume that exact same snapshot, guaranteeing draw/hit identity.
//!
//! Host text measurements remain explicit caller-supplied widths until font-metric
//! qualification (#213 / S11) is complete.

/// Resource limits (OURS).
pub const MAX_SEGMENTS: usize = 4096;
pub const MAX_COMPLETIONS: usize = 4096;
pub const MAX_HISTORY: u64 = 1_000_000;
pub const MAX_COORD: f64 = 1e12;
pub const MAX_SCALE: f64 = 1e6;

/// Console layout scale-1 constants (OURS).
pub const CONSOLE_TEXT_PAD_X: f64 = 10.0;
pub const CONSOLE_PROMPT_DROP: f64 = 4.0;
pub const CONSOLE_FOCUS_INSET_Y: f64 = 1.0;
pub const CONSOLE_FOCUS_HEIGHT: f64 = 1.0;
pub const CONSOLE_CARET_X_OFFSET: f64 = 1.0;
pub const CONSOLE_CARET_RIGHT_OFFSET: f64 = 1.5;
pub const CONSOLE_CARET_BELOW: f64 = 2.0;
pub const CONSOLE_CARET_ABOVE: f64 = 12.0;
pub const CONSOLE_UNDERLINE_Y0: f64 = 3.0;
pub const CONSOLE_UNDERLINE_Y1: f64 = 1.5;
pub const CONSOLE_HIT_SLACK: f64 = 2.0;
pub const CONSOLE_MIN_BOX_H: f64 = 8.0;

/// Request flags.
pub const REQ_SCALE_METRICS: u32 = 1 << 0;
pub const REQ_SHOW_COMPLETIONS: u32 = 1 << 1;
pub const REQ_INPUT_ACTIVE: u32 = 1 << 2;
pub const REQ_HAS_SELECTION: u32 = 1 << 3;
pub const REQ_CONSOLE_LAYOUT: u32 = 1 << 4;
pub const REQ_FLAG_MASK: u32 = REQ_SCALE_METRICS
    | REQ_SHOW_COMPLETIONS
    | REQ_INPUT_ACTIVE
    | REQ_HAS_SELECTION
    | REQ_CONSOLE_LAYOUT;

/// Segment flags.
pub const SEG_ACTIVE_MODE: u32 = 1 << 0;
pub const SEG_HOVERED: u32 = 1 << 1;
pub const SEG_FLAG_MASK: u32 = SEG_ACTIVE_MODE | SEG_HOVERED;

/// Completion entry flags.
pub const COMP_CLICKABLE: u32 = 1 << 0;
pub const COMP_HIGHLIGHTED: u32 = 1 << 1;
pub const COMP_FLAG_MASK: u32 = COMP_CLICKABLE | COMP_HIGHLIGHTED;

/// Draw/hit item kinds.
pub const ITEM_BACKGROUND: u32 = 0;
pub const ITEM_CLIP_FRAME: u32 = 1;
pub const ITEM_HISTORY_ROW: u32 = 2;
pub const ITEM_PROMPT_LINE: u32 = 3;
pub const ITEM_OPTION_SEGMENT: u32 = 4;
pub const ITEM_COMPLETION_ROW: u32 = 5;
pub const ITEM_SELECTION_RECT: u32 = 6;
pub const ITEM_CARET_RECT: u32 = 7;
pub const ITEM_CONSOLE_BOX: u32 = 8;
pub const ITEM_FOCUS_LINE: u32 = 9;
pub const ITEM_TEXT_SEGMENT: u32 = 10;
pub const ITEM_MODE_UNDERLINE: u32 = 11;
pub const ITEM_INPUT_TEXT: u32 = 12;

/// Draw/hit item flags.
pub const ITEM_FLAG_CLICKABLE: u32 = 1 << 0;
pub const ITEM_FLAG_CLIPPED: u32 = 1 << 1;
pub const ITEM_FLAG_ACTIVE_MODE: u32 = 1 << 2;
pub const ITEM_FLAG_HIGHLIGHTED: u32 = 1 << 3;

/// Hit kinds.
pub const HIT_OUTSIDE: u32 = 0;
pub const HIT_BACKGROUND: u32 = 1;
pub const HIT_HISTORY_ROW: u32 = 2;
pub const HIT_PROMPT_LINE: u32 = 3;
pub const HIT_OPTION: u32 = 4;
pub const HIT_COMPLETION: u32 = 5;

pub type Rect = [f64; 4];

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SegmentInput {
    pub width: f64,
    pub option_index: i64,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayoutParams {
    pub flags: u32,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
    pub line_h: f64,
    pub pad_x: f64,
    pub pad_y: f64,
    pub top_inset: f64,
    pub history_count: u64,
    pub scroll_offset: u64,
    pub max_completions: u64,
    pub prompt_x_offset: f64,
    pub input_x: f64,
    pub selection_x0: f64,
    pub selection_x1: f64,
    pub caret_x: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DrawItem {
    pub kind: u32,
    pub flags: u32,
    pub index: i64,
    pub rect: Rect,
    pub unclipped_rect: Rect,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HitResult {
    pub kind: u32,
    pub flags: u32,
    pub index: i64,
    pub item_index: u64,
    pub rect: Rect,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CmdbarSnapshot {
    pub revision: u64,
    pub width: f64,
    pub height: f64,
    pub effective_scale: f64,
    pub effective_line_h: f64,
    pub prompt_y: f64,
    pub clip_rect: Rect,
    pub max_history: u64,
    pub visible_history: u64,
    pub scroll_offset: u64,
    pub max_scroll: u64,
    pub visible_completions: u64,
    pub items: Vec<DrawItem>,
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

/// Validate all layout parameters and explicit host-measured inputs.
/// Returns `Ok(())` or `Err(status)` (`1` = argument error, `3` = resource bound).
pub fn validate_inputs(
    params: &LayoutParams,
    segments: &[SegmentInput],
    completion_flags: &[u32],
) -> Result<(), u32> {
    if segments.len() > MAX_SEGMENTS || completion_flags.len() > MAX_COMPLETIONS {
        return Err(3);
    }
    if params.history_count > MAX_HISTORY || params.max_completions > MAX_COMPLETIONS as u64 {
        return Err(3);
    }
    if params.flags & !REQ_FLAG_MASK != 0 {
        return Err(1);
    }
    if params.flags & REQ_CONSOLE_LAYOUT != 0
        && (params.flags & (REQ_SCALE_METRICS | REQ_SHOW_COMPLETIONS) != 0
            || !completion_flags.is_empty()
            || !pos_bounded(params.pad_y, MAX_SCALE))
    {
        return Err(1);
    }
    if !nonneg_bounded(params.width, MAX_COORD)
        || !nonneg_bounded(params.height, MAX_COORD)
        || !pos_bounded(params.scale, MAX_SCALE)
        || !pos_bounded(params.line_h, MAX_SCALE)
        || !nonneg_bounded(params.pad_x, MAX_SCALE)
        || !nonneg_bounded(params.pad_y, MAX_SCALE)
        || !nonneg_bounded(params.top_inset, MAX_SCALE)
        || !nonneg_bounded(params.prompt_x_offset, MAX_COORD)
        || !nonneg_bounded(params.input_x, MAX_COORD)
        || !nonneg_bounded(params.selection_x0, MAX_COORD)
        || !nonneg_bounded(params.selection_x1, MAX_COORD)
        || !nonneg_bounded(params.caret_x, MAX_COORD)
    {
        return Err(1);
    }
    if params.flags & REQ_HAS_SELECTION != 0 && params.selection_x1 < params.selection_x0 {
        return Err(1);
    }
    for seg in segments {
        if !nonneg_bounded(seg.width, MAX_COORD)
            || seg.option_index < -1
            || seg.flags & !SEG_FLAG_MASK != 0
            || seg.reserved != 0
        {
            return Err(1);
        }
    }
    for &cf in completion_flags {
        if cf & !COMP_FLAG_MASK != 0 {
            return Err(1);
        }
    }
    Ok(())
}

/// Build an immutable command-bar layout snapshot for `revision`.
///
/// The resulting `items` vector is the single source of truth for both
/// rendering (`read`) and pointer hit testing (`hit`).
pub fn build_snapshot(
    revision: u64,
    params: &LayoutParams,
    segments: &[SegmentInput],
    completion_flags: &[u32],
) -> CmdbarSnapshot {
    if params.flags & REQ_CONSOLE_LAYOUT != 0 {
        return build_console_snapshot(revision, params, segments);
    }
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
    let eff_top_inset = if scale_metrics {
        (params.top_inset * params.scale).max(0.0)
    } else {
        params.top_inset
    };

    let bar_h = (params.height - eff_top_inset).max(0.0);
    let clip_x0 = eff_pad_x.min(params.width);
    let clip_x1 = (params.width - eff_pad_x).max(clip_x0);
    let clip_y0 = eff_pad_y.min(bar_h);
    let clip_y1 = (bar_h - eff_pad_y).max(clip_y0);
    let clip_rect: Rect = [clip_x0, clip_y0, clip_x1, clip_y1];

    let prompt_y = eff_pad_y;
    let usable = (bar_h - eff_pad_y * 2.0).max(0.0);
    let lines_fit = (usable / eff_line_h).floor() as u64;
    let max_history = lines_fit.saturating_sub(1);
    let max_scroll = params.history_count.saturating_sub(max_history);
    let scroll_offset = params.scroll_offset.min(max_scroll);
    let visible_history = params.history_count.min(max_history);

    let show_completions = params.flags & REQ_SHOW_COMPLETIONS != 0;
    let visible_completions = if show_completions && !completion_flags.is_empty() {
        let comp_usable = (bar_h - eff_pad_y - (prompt_y + eff_line_h)).max(0.0);
        let comp_room = ((comp_usable / eff_line_h).floor() as u64).min(params.max_completions);
        (completion_flags.len() as u64).min(comp_room)
    } else {
        0
    };

    let mut items = Vec::with_capacity(
        4 + visible_history as usize + segments.len() + visible_completions as usize,
    );

    // 0: Background rect covering the full region.
    let bg_rect: Rect = [0.0, 0.0, params.width, params.height];
    items.push(DrawItem {
        kind: ITEM_BACKGROUND,
        flags: 0,
        index: -1,
        rect: bg_rect,
        unclipped_rect: bg_rect,
    });

    // 1: Clip frame representing the drawable interior.
    items.push(DrawItem {
        kind: ITEM_CLIP_FRAME,
        flags: 0,
        index: -1,
        rect: clip_rect,
        unclipped_rect: clip_rect,
    });

    // 2: Visible history rows (oldest at highest y, newest immediately above prompt).
    let end_hist = params.history_count - scroll_offset;
    let start_hist = end_hist - visible_history;
    for i in 0..visible_history {
        let hist_idx = start_hist + i;
        let y0 = prompt_y + eff_line_h * (visible_history - i) as f64;
        let unclipped = [clip_x0, y0, clip_x1, y0 + eff_line_h];
        if let Some(clipped) = rect_intersect(unclipped, clip_rect) {
            let mut flags = 0;
            if is_clipped(clipped, unclipped) {
                flags |= ITEM_FLAG_CLIPPED;
            }
            items.push(DrawItem {
                kind: ITEM_HISTORY_ROW,
                flags,
                index: hist_idx as i64,
                rect: clipped,
                unclipped_rect: unclipped,
            });
        }
    }

    // 3: Prompt line band pinned at bottom.
    let prompt_unclipped = [clip_x0, prompt_y, clip_x1, prompt_y + eff_line_h];
    if let Some(prompt_clipped) = rect_intersect(prompt_unclipped, clip_rect) {
        let mut flags = 0;
        if is_clipped(prompt_clipped, prompt_unclipped) {
            flags |= ITEM_FLAG_CLIPPED;
        }
        items.push(DrawItem {
            kind: ITEM_PROMPT_LINE,
            flags,
            index: -1,
            rect: prompt_clipped,
            unclipped_rect: prompt_unclipped,
        });
    }

    // 4: Clickable option segments walked from explicit host-measured widths.
    let mut x = eff_pad_x + params.prompt_x_offset;
    for seg in segments {
        let x0 = x;
        let x1 = x + seg.width;
        x = x1;
        if seg.option_index < 0 {
            continue;
        }
        let unclipped = [x0, prompt_y, x1, prompt_y + eff_line_h];
        if let Some(clipped) = rect_intersect(unclipped, clip_rect) {
            let mut flags = ITEM_FLAG_CLICKABLE;
            if is_clipped(clipped, unclipped) {
                flags |= ITEM_FLAG_CLIPPED;
            }
            if seg.flags & SEG_ACTIVE_MODE != 0 {
                flags |= ITEM_FLAG_ACTIVE_MODE;
            }
            if seg.flags & SEG_HOVERED != 0 {
                flags |= ITEM_FLAG_HIGHLIGHTED;
            }
            items.push(DrawItem {
                kind: ITEM_OPTION_SEGMENT,
                flags,
                index: seg.option_index,
                rect: clipped,
                unclipped_rect: unclipped,
            });
        }
    }

    // 5: Inline completion rows stacked upward from just above the prompt.
    for (i, &cf) in completion_flags
        .iter()
        .take(visible_completions as usize)
        .enumerate()
    {
        let y0 = prompt_y + eff_line_h * (i + 1) as f64;
        let unclipped = [clip_x0, y0, clip_x1, y0 + eff_line_h];
        if let Some(clipped) = rect_intersect(unclipped, clip_rect) {
            let mut flags = 0;
            if cf & COMP_CLICKABLE != 0 {
                flags |= ITEM_FLAG_CLICKABLE;
            }
            if cf & COMP_HIGHLIGHTED != 0 {
                flags |= ITEM_FLAG_HIGHLIGHTED;
            }
            if is_clipped(clipped, unclipped) {
                flags |= ITEM_FLAG_CLIPPED;
            }
            items.push(DrawItem {
                kind: ITEM_COMPLETION_ROW,
                flags,
                index: i as i64,
                rect: clipped,
                unclipped_rect: unclipped,
            });
        }
    }

    // 6: Input selection highlight rect (explicit host-measured x bounds).
    if params.flags & REQ_HAS_SELECTION != 0 && params.selection_x1 > params.selection_x0 {
        let unclipped = [
            params.input_x + params.selection_x0,
            prompt_y,
            params.input_x + params.selection_x1,
            prompt_y + eff_line_h,
        ];
        if let Some(clipped) = rect_intersect(unclipped, clip_rect) {
            let mut flags = 0;
            if is_clipped(clipped, unclipped) {
                flags |= ITEM_FLAG_CLIPPED;
            }
            items.push(DrawItem {
                kind: ITEM_SELECTION_RECT,
                flags,
                index: -1,
                rect: clipped,
                unclipped_rect: unclipped,
            });
        }
    }

    // 7: Active input caret rect (explicit host-measured caret_x).
    if params.flags & REQ_INPUT_ACTIVE != 0 {
        let caret_w = (1.5 * params.scale).max(1.0);
        let unclipped = [
            params.input_x + params.caret_x,
            prompt_y,
            params.input_x + params.caret_x + caret_w,
            prompt_y + eff_line_h,
        ];
        if let Some(clipped) = rect_intersect(unclipped, clip_rect) {
            let mut flags = 0;
            if is_clipped(clipped, unclipped) {
                flags |= ITEM_FLAG_CLIPPED;
            }
            items.push(DrawItem {
                kind: ITEM_CARET_RECT,
                flags,
                index: -1,
                rect: clipped,
                unclipped_rect: unclipped,
            });
        }
    }

    CmdbarSnapshot {
        revision,
        width: params.width,
        height: params.height,
        effective_scale: params.scale,
        effective_line_h: eff_line_h,
        prompt_y,
        clip_rect,
        max_history,
        visible_history,
        scroll_offset,
        max_scroll,
        visible_completions,
        items,
    }
}

/// Build an immutable framed two-line console layout snapshot (`REQ_CONSOLE_LAYOUT`, #489).
///
/// Field mapping in console mode (no struct size change):
/// - `top_inset`: toolbar tab-row height
/// - `pad_x`: console margin (already scaled)
/// - `pad_y`: input font size (already scaled, strictly positive)
/// - `line_h`: option hit-band height (already scaled, strictly positive)
/// - `prompt_x_offset`: trailing space width after prompt segments before input text
/// - `selection_x0` / `selection_x1` / `caret_x`: host-measured offsets from input text origin
fn build_console_snapshot(
    revision: u64,
    params: &LayoutParams,
    segments: &[SegmentInput],
) -> CmdbarSnapshot {
    let scale = params.scale;
    let margin = params.pad_x;
    let input_font = params.pad_y;
    let opt_band_h = params.line_h;
    let min_box_h = CONSOLE_MIN_BOX_H * scale;

    let box_x0 = margin.min(params.width);
    let box_x1 = (params.width - margin).max(box_x0);
    let box_y0 = margin.min(params.height);
    let box_y1 = (params.height - params.top_inset - margin).max(box_y0);
    let console_h = (box_y1 - box_y0).max(0.0);
    let clip_rect: Rect = [box_x0, box_y0, box_x1, box_y1];
    let prompt_y = box_y0 + console_h * 0.25 - CONSOLE_PROMPT_DROP * scale;

    let bg_rect: Rect = [0.0, 0.0, params.width, params.height];
    let emit_box = console_h > min_box_h && box_x1 > box_x0;
    if !emit_box {
        return CmdbarSnapshot {
            revision,
            width: params.width,
            height: params.height,
            effective_scale: scale,
            effective_line_h: opt_band_h,
            prompt_y,
            clip_rect,
            max_history: 0,
            visible_history: 0,
            scroll_offset: 0,
            max_scroll: 0,
            visible_completions: 0,
            items: vec![
                DrawItem {
                    kind: ITEM_BACKGROUND,
                    flags: 0,
                    index: -1,
                    rect: bg_rect,
                    unclipped_rect: bg_rect,
                },
                DrawItem {
                    kind: ITEM_CLIP_FRAME,
                    flags: 0,
                    index: -1,
                    rect: clip_rect,
                    unclipped_rect: clip_rect,
                },
            ],
        };
    }

    let text_x0 = (margin + CONSOLE_TEXT_PAD_X * scale).min(box_x1);
    let history_y = box_y0 + console_h * 0.75 - CONSOLE_PROMPT_DROP * scale;
    let hit_slack = CONSOLE_HIT_SLACK * scale;

    let max_history = 1u64;
    let max_scroll = params.history_count.saturating_sub(max_history);
    let scroll_offset = params.scroll_offset.min(max_scroll);
    let visible_history = params.history_count.min(max_history);

    let mut items = Vec::with_capacity(9 + segments.len() * 3);

    // 0: Full-region background.
    items.push(DrawItem {
        kind: ITEM_BACKGROUND,
        flags: 0,
        index: -1,
        rect: bg_rect,
        unclipped_rect: bg_rect,
    });

    // 1: Clip frame matching the console box interior.
    items.push(DrawItem {
        kind: ITEM_CLIP_FRAME,
        flags: 0,
        index: -1,
        rect: clip_rect,
        unclipped_rect: clip_rect,
    });

    // 2: Framed console box.
    items.push(DrawItem {
        kind: ITEM_CONSOLE_BOX,
        flags: 0,
        index: -1,
        rect: clip_rect,
        unclipped_rect: clip_rect,
    });

    // 3: Input-focus rule along the bottom of the console box.
    if params.flags & REQ_INPUT_ACTIVE != 0 {
        let focus_y0 = box_y0 + CONSOLE_FOCUS_INSET_Y * scale;
        let focus_y1 = focus_y0 + CONSOLE_FOCUS_HEIGHT * scale;
        let focus_unclipped = [
            2.0 * margin,
            focus_y0,
            params.width - 2.0 * margin,
            focus_y1,
        ];
        if let Some(clipped) = rect_intersect(focus_unclipped, clip_rect) {
            let flags = if is_clipped(clipped, focus_unclipped) {
                ITEM_FLAG_CLIPPED
            } else {
                0
            };
            items.push(DrawItem {
                kind: ITEM_FOCUS_LINE,
                flags,
                index: -1,
                rect: clipped,
                unclipped_rect: focus_unclipped,
            });
        }
    }

    // 4: Single visible history line on the upper row of the two-line console.
    if visible_history > 0 {
        let hist_idx = params.history_count - 1 - scroll_offset;
        let unclipped = [text_x0, history_y, box_x1, history_y + opt_band_h];
        if let Some(clipped) = rect_intersect(unclipped, clip_rect) {
            let flags = if is_clipped(clipped, unclipped) {
                ITEM_FLAG_CLIPPED
            } else {
                0
            };
            items.push(DrawItem {
                kind: ITEM_HISTORY_ROW,
                flags,
                index: hist_idx as i64,
                rect: clipped,
                unclipped_rect: unclipped,
            });
        }
    }

    // 5: Prompt line band on the lower row.
    let prompt_unclipped = [text_x0, prompt_y - hit_slack, box_x1, prompt_y + opt_band_h];
    if let Some(clipped) = rect_intersect(prompt_unclipped, clip_rect) {
        let flags = if is_clipped(clipped, prompt_unclipped) {
            ITEM_FLAG_CLIPPED
        } else {
            0
        };
        items.push(DrawItem {
            kind: ITEM_PROMPT_LINE,
            flags,
            index: -1,
            rect: clipped,
            unclipped_rect: prompt_unclipped,
        });
    }

    // 6: Prompt text pieces, clickable option hit boxes, and active-mode underlines.
    let mut x = text_x0;
    for (seg_idx, seg) in segments.iter().enumerate() {
        let x0 = x;
        let x1 = x + seg.width;
        x = x1;

        let mut style_flags = 0u32;
        if seg.flags & SEG_ACTIVE_MODE != 0 {
            style_flags |= ITEM_FLAG_ACTIVE_MODE;
        }
        if seg.flags & SEG_HOVERED != 0 {
            style_flags |= ITEM_FLAG_HIGHLIGHTED;
        }

        let text_unclipped = [x0, prompt_y, x1, prompt_y + opt_band_h];
        if let Some(clipped) = rect_intersect(text_unclipped, clip_rect) {
            let mut flags = style_flags;
            if is_clipped(clipped, text_unclipped) {
                flags |= ITEM_FLAG_CLIPPED;
            }
            items.push(DrawItem {
                kind: ITEM_TEXT_SEGMENT,
                flags,
                index: seg_idx as i64,
                rect: clipped,
                unclipped_rect: text_unclipped,
            });
        }

        if seg.option_index >= 0 {
            let opt_unclipped = [x0, prompt_y - hit_slack, x1, prompt_y + opt_band_h];
            if let Some(clipped) = rect_intersect(opt_unclipped, clip_rect) {
                let mut flags = ITEM_FLAG_CLICKABLE | style_flags;
                if is_clipped(clipped, opt_unclipped) {
                    flags |= ITEM_FLAG_CLIPPED;
                }
                items.push(DrawItem {
                    kind: ITEM_OPTION_SEGMENT,
                    flags,
                    index: seg.option_index,
                    rect: clipped,
                    unclipped_rect: opt_unclipped,
                });
            }

            if seg.flags & SEG_ACTIVE_MODE != 0 {
                let u_unclipped = [
                    x0,
                    prompt_y - CONSOLE_UNDERLINE_Y0 * scale,
                    x1,
                    prompt_y - CONSOLE_UNDERLINE_Y1 * scale,
                ];
                if let Some(clipped) = rect_intersect(u_unclipped, clip_rect) {
                    let mut flags = style_flags;
                    if is_clipped(clipped, u_unclipped) {
                        flags |= ITEM_FLAG_CLIPPED;
                    }
                    items.push(DrawItem {
                        kind: ITEM_MODE_UNDERLINE,
                        flags,
                        index: seg.option_index,
                        rect: clipped,
                        unclipped_rect: u_unclipped,
                    });
                }
            }
        }
    }

    // 7: Input text origin, selection highlight, and active caret.
    let input_origin_x = x + params.prompt_x_offset;

    if params.flags & REQ_HAS_SELECTION != 0 && params.selection_x1 > params.selection_x0 {
        let sel_unclipped = [
            input_origin_x + params.selection_x0,
            prompt_y - CONSOLE_CARET_BELOW * scale,
            input_origin_x + params.selection_x1,
            prompt_y + input_font,
        ];
        if let Some(clipped) = rect_intersect(sel_unclipped, clip_rect) {
            let flags = if is_clipped(clipped, sel_unclipped) {
                ITEM_FLAG_CLIPPED
            } else {
                0
            };
            items.push(DrawItem {
                kind: ITEM_SELECTION_RECT,
                flags,
                index: -1,
                rect: clipped,
                unclipped_rect: sel_unclipped,
            });
        }
    }

    let input_unclipped = [
        input_origin_x,
        prompt_y,
        box_x1.max(input_origin_x),
        prompt_y + input_font,
    ];
    if let Some(clipped) = rect_intersect(input_unclipped, clip_rect) {
        let flags = if is_clipped(clipped, input_unclipped) {
            ITEM_FLAG_CLIPPED
        } else {
            0
        };
        items.push(DrawItem {
            kind: ITEM_INPUT_TEXT,
            flags,
            index: -1,
            rect: clipped,
            unclipped_rect: input_unclipped,
        });
    }

    if params.flags & REQ_INPUT_ACTIVE != 0 {
        // Preserve the host fill endpoints, not a minimum-width stroke:
        // fill(x + 1, ..., x + scaled(1.5), ...).
        let caret_origin = input_origin_x + params.caret_x;
        let caret_x0 = caret_origin + CONSOLE_CARET_X_OFFSET;
        let caret_x1 = caret_origin + CONSOLE_CARET_RIGHT_OFFSET * scale;
        let caret_unclipped = [
            caret_x0,
            prompt_y - CONSOLE_CARET_BELOW * scale,
            caret_x1,
            prompt_y + CONSOLE_CARET_ABOVE * scale,
        ];
        if let Some(clipped) = rect_intersect(caret_unclipped, clip_rect) {
            let flags = if is_clipped(clipped, caret_unclipped) {
                ITEM_FLAG_CLIPPED
            } else {
                0
            };
            items.push(DrawItem {
                kind: ITEM_CARET_RECT,
                flags,
                index: -1,
                rect: clipped,
                unclipped_rect: caret_unclipped,
            });
        }
    }

    CmdbarSnapshot {
        revision,
        width: params.width,
        height: params.height,
        effective_scale: scale,
        effective_line_h: opt_band_h,
        prompt_y,
        clip_rect,
        max_history,
        visible_history,
        scroll_offset,
        max_scroll,
        visible_completions: 0,
        items,
    }
}

impl CmdbarSnapshot {
    /// Hit-test `(x, y)` directly against the immutable `items` in this snapshot.
    ///
    /// Priority matches `_click_command_bar`:
    /// 1. Outside region `[0, width) x [0, height)` -> `HIT_OUTSIDE`
    /// 2. Completion rows (clickable -> `HIT_COMPLETION`; non-clickable divider -> `HIT_BACKGROUND`)
    /// 3. Clickable option segments -> `HIT_OPTION`
    /// 4. Prompt line -> `HIT_PROMPT_LINE`
    /// 5. History rows -> `HIT_HISTORY_ROW`
    /// 6. Background -> `HIT_BACKGROUND`
    pub fn hit(&self, x: f64, y: f64) -> HitResult {
        let bg = [0.0, 0.0, self.width, self.height];
        if !rect_contains(bg, x, y) {
            return HitResult {
                kind: HIT_OUTSIDE,
                flags: 0,
                index: -1,
                item_index: u64::MAX,
                rect: [0.0; 4],
            };
        }

        // 1. Completion rows (stacked above prompt; non-clickable divider consumes click on background).
        for (idx, item) in self.items.iter().enumerate() {
            if item.kind == ITEM_COMPLETION_ROW && rect_contains(item.rect, x, y) {
                if item.flags & ITEM_FLAG_CLICKABLE != 0 {
                    return HitResult {
                        kind: HIT_COMPLETION,
                        flags: item.flags,
                        index: item.index,
                        item_index: idx as u64,
                        rect: item.rect,
                    };
                }
                return HitResult {
                    kind: HIT_BACKGROUND,
                    flags: item.flags,
                    index: -1,
                    item_index: idx as u64,
                    rect: item.rect,
                };
            }
        }

        // 2. Clickable option segments on the prompt line.
        for (idx, item) in self.items.iter().enumerate() {
            if item.kind == ITEM_OPTION_SEGMENT
                && item.flags & ITEM_FLAG_CLICKABLE != 0
                && rect_contains(item.rect, x, y)
            {
                return HitResult {
                    kind: HIT_OPTION,
                    flags: item.flags,
                    index: item.index,
                    item_index: idx as u64,
                    rect: item.rect,
                };
            }
        }

        // 3. Prompt line band.
        for (idx, item) in self.items.iter().enumerate() {
            if item.kind == ITEM_PROMPT_LINE && rect_contains(item.rect, x, y) {
                return HitResult {
                    kind: HIT_PROMPT_LINE,
                    flags: item.flags,
                    index: -1,
                    item_index: idx as u64,
                    rect: item.rect,
                };
            }
        }

        // 4. Visible history rows.
        for (idx, item) in self.items.iter().enumerate() {
            if item.kind == ITEM_HISTORY_ROW && rect_contains(item.rect, x, y) {
                return HitResult {
                    kind: HIT_HISTORY_ROW,
                    flags: item.flags,
                    index: item.index,
                    item_index: idx as u64,
                    rect: item.rect,
                };
            }
        }

        // 5. Bar background (index 0).
        HitResult {
            kind: HIT_BACKGROUND,
            flags: 0,
            index: -1,
            item_index: 0,
            rect: bg,
        }
    }
}
