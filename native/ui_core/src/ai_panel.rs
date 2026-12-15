//! AI dock panel policy, transcript scrolling, review-keyboard state machine,
//! and panel chrome layout (#378).
//!
//! Pure Rust implementation with zero panics and no host/Blender dependencies.
//! Approval authority remains in native automation code; this module owns the
//! UI focus, keyboard-review reachability, transcript geometry, scrolling,
//! click routing, and panel chrome math.

/// Message role in the AI transcript.
pub const ROLE_USER: u32 = 0;
pub const ROLE_ASSISTANT: u32 = 1;
pub const ROLE_STATUS: u32 = 2;

/// Review keyboard focus target.
pub const FOCUS_NONE: u32 = 0;
pub const FOCUS_APPROVE: u32 = 1;
pub const FOCUS_REJECT: u32 = 2;

/// Review keyboard decision action.
pub const DECISION_NONE: u32 = 0;
pub const DECISION_APPROVE: u32 = 1;
pub const DECISION_REJECT_DRAWN: u32 = 2;
pub const DECISION_REJECT_PENDING: u32 = 3;

/// Normalized AI panel event key codes.
pub const KEY_OTHER: u32 = 0;
pub const KEY_LEFTMOUSE: u32 = 1;
pub const KEY_RIGHTMOUSE: u32 = 2;
pub const KEY_MIDDLEMOUSE: u32 = 3;
pub const KEY_WHEELUPMOUSE: u32 = 4;
pub const KEY_WHEELDOWNMOUSE: u32 = 5;
pub const KEY_TAB: u32 = 6;
pub const KEY_RET: u32 = 7;
pub const KEY_NUMPAD_ENTER: u32 = 8;
pub const KEY_ESC: u32 = 9;
pub const KEY_HOME: u32 = 10;
pub const KEY_END: u32 = 11;
pub const KEY_PAGE_UP: u32 = 12;
pub const KEY_PAGE_DOWN: u32 = 13;
pub const KEY_UP_ARROW: u32 = 14;
pub const KEY_DOWN_ARROW: u32 = 15;

/// Normalized event value codes.
pub const VALUE_OTHER: u32 = 0;
pub const VALUE_PRESS: u32 = 1;
pub const VALUE_REPEAT: u32 = 2;

/// Composer focus update instruction.
pub const COMPOSER_FOCUS_NO_CHANGE: u32 = 0;
pub const COMPOSER_FOCUS_CLEAR: u32 = 1;
pub const COMPOSER_FOCUS_SET: u32 = 2;

/// Transcript event operation mode.
pub const TRANSCRIPT_OP_EVENT: u32 = 0;
pub const TRANSCRIPT_OP_SCROLL_KEY: u32 = 1;
pub const TRANSCRIPT_OP_CLAMP_OFFSET: u32 = 2;

/// Click routing result action.
pub const CLICK_NONE: u32 = 0;
pub const CLICK_REVIEW_APPROVE: u32 = 1;
pub const CLICK_REVIEW_REJECT: u32 = 2;
pub const CLICK_REVIEW_BODY: u32 = 3;
pub const CLICK_TRANSCRIPT: u32 = 4;
pub const CLICK_INPUT: u32 = 5;
pub const CLICK_BUTTON_NEW: u32 = 6;
pub const CLICK_BUTTON_MODE: u32 = 7;
pub const CLICK_BUTTON_SETTINGS: u32 = 8;
pub const CLICK_BUTTON_CANCEL: u32 = 9;
pub const CLICK_BUTTON_SEND: u32 = 10;

/// Status text key for `_draw_ai_panel`.
pub const STATUS_TEXT_CUSTOM_ERROR: u32 = 0;
pub const STATUS_TEXT_CONNECTED_BUILD: u32 = 1;
pub const STATUS_TEXT_CONNECTED_REVIEW: u32 = 2;
pub const STATUS_TEXT_SENDING: u32 = 3;
pub const STATUS_TEXT_AWAITING_REVIEW: u32 = 4;
pub const STATUS_TEXT_DEFAULT: u32 = 5;

/// Assistant state status code for chrome calculation.
pub const AI_STATUS_OTHER: u32 = 0;
pub const AI_STATUS_CONNECTED: u32 = 1;
pub const AI_STATUS_SENDING: u32 = 2;
pub const AI_STATUS_AWAITING_REVIEW: u32 = 3;

/// Maximum transcript items supported per call.
pub const MAX_TRANSCRIPT_ITEMS: usize = 4096;

/// JSON payload for `narwhal_ui_ai_panel_tables_v1`: palettes, role labels,
/// and status strings owned by Rust.
pub fn tables_json() -> &'static str {
    concat!(
        "{",
        "\"palettes\":{",
        "\"light\":{",
        "\"canvas\":[238,243,249],",
        "\"assistant\":[255,255,255],",
        "\"assistant_border\":[214,225,239],",
        "\"user\":[226,237,255],",
        "\"user_border\":[187,210,242],",
        "\"meta\":[82,103,126],",
        "\"meta_bg\":[229,238,250],",
        "\"notice\":[244,247,250],",
        "\"notice_border\":[220,228,238]",
        "},",
        "\"dark\":{",
        "\"canvas\":[41,41,41],",
        "\"assistant\":[57,57,57],",
        "\"assistant_border\":[80,80,80],",
        "\"user\":[38,63,91],",
        "\"user_border\":[67,101,139],",
        "\"meta\":[186,197,211],",
        "\"meta_bg\":[41,67,95],",
        "\"notice\":[53,53,53],",
        "\"notice_border\":[83,83,83]",
        "}",
        "},",
        "\"role_labels\":{",
        "\"user\":\"You\",",
        "\"assistant\":\"AI \u{00b7} unverified\",",
        "\"status\":\"\"",
        "},",
        "\"status_messages\":{",
        "\"connected_build\":\"Build on \u{00b7} requested modeling steps run automatically\",",
        "\"connected_review\":\"Review mode \u{00b7} approve each modeling batch before it runs\",",
        "\"sending\":\"Waiting for the provider...\",",
        "\"awaiting_review\":\"Review one action above. Esc rejects; Cancel abandons the request.\",",
        "\"default\":\"Describe a design \u{00b7} Build off means review before applying\"",
        "}",
        "}"
    )
}

#[inline]
pub fn inside_box(x: f64, y: f64, rect: [f64; 4]) -> bool {
    x >= rect[0] && x < rect[2] && y >= rect[1] && y < rect[3]
}

#[inline]
pub fn is_mouse_button(key: u32) -> bool {
    matches!(key, KEY_LEFTMOUSE | KEY_RIGHTMOUSE | KEY_MIDDLEMOUSE)
}

#[inline]
pub fn is_wheel(key: u32) -> bool {
    matches!(key, KEY_WHEELUPMOUSE | KEY_WHEELDOWNMOUSE)
}

#[inline]
pub fn is_pointer_event(key: u32) -> bool {
    is_mouse_button(key) || is_wheel(key)
}

/// Clamp transcript scroll offset to `[0, max(0, content_height - viewport_height)]`.
/// Non-finite inputs clamp safely to `0.0`.
#[inline]
pub fn scroll_offset(offset: f64, content_height: f64, viewport_height: f64) -> f64 {
    if !offset.is_finite() || !content_height.is_finite() || !viewport_height.is_finite() {
        return 0.0;
    }
    let max_scroll = (content_height - viewport_height).max(0.0);
    offset.max(0.0).min(max_scroll)
}

/// Keyboard browsing while the transcript (not the composer) has focus.
/// Returns `Some(new_offset)` if `key` is a transcript scroll key, or `None`.
pub fn scroll_key(
    key: u32,
    offset: f64,
    content_height: f64,
    viewport_height: f64,
    scale: f64,
) -> Option<f64> {
    let page = (16.0 * scale).max(viewport_height * 0.9);
    let next = match key {
        KEY_HOME => content_height,
        KEY_END => 0.0,
        KEY_PAGE_UP => offset + page,
        KEY_UP_ARROW => offset + 48.0 * scale,
        KEY_PAGE_DOWN => offset - page,
        KEY_DOWN_ARROW => offset - 48.0 * scale,
        _ => return None,
    };
    Some(scroll_offset(next, content_height, viewport_height))
}

/// Compute transcript wrap widths (normal and status) for a given box width and DPI scale.
pub fn transcript_wrap_widths(width: f64, scale: f64) -> (f64, f64) {
    let s = scale.max(0.5);
    let w = width.max(1.0);
    let inset = (10.0 * s).min(w / 4.0);
    let available = (w - 2.0 * inset).max(1.0);

    let max_w_normal = available * 0.95;
    let pad_normal = (10.0 * s).min(max_w_normal / 4.0);
    let text_w_normal = (max_w_normal - 2.0 * pad_normal).max(1.0);

    let max_w_status = available;
    let pad_status = (8.0 * s).min(max_w_status / 4.0);
    let text_w_status = (max_w_status - 2.0 * pad_status).max(1.0);

    (text_w_normal, text_w_status)
}

/// Input per transcript message after BLF wrapping.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TranscriptItemIn {
    pub role: u32,
    pub line_count: u32,
    pub max_line_width: f64,
}

/// Computed layout for one transcript message.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TranscriptItemOut {
    pub role: u32,
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub bubble: [f64; 4],
    pub padding: f64,
    pub line_h: f64,
}

/// Compute top-down transcript layout matching `ai_presentation.transcript_layout`.
/// Returns `None` if any item has an unsupported role or non-finite measurement.
pub fn layout_transcript(
    width: f64,
    scale: f64,
    items: &[TranscriptItemIn],
) -> Option<(Vec<TranscriptItemOut>, f64)> {
    if !width.is_finite() || !scale.is_finite() || items.len() > MAX_TRANSCRIPT_ITEMS {
        return None;
    }
    let s = scale.max(0.5);
    let w = width.max(1.0);
    let inset = (10.0 * s).min(w / 4.0);
    let available = (w - 2.0 * inset).max(1.0);
    let mut cursor = 13.0 * s;
    let mut out = Vec::with_capacity(items.len());

    for item in items {
        if !matches!(item.role, ROLE_USER | ROLE_ASSISTANT | ROLE_STATUS) {
            return None;
        }
        if !item.max_line_width.is_finite() || item.max_line_width < 0.0 {
            return None;
        }
        let status = item.role == ROLE_STATUS;
        let max_width = if status { available } else { available * 0.95 };
        let padding = ((if status { 8.0 } else { 10.0 }) * s).min(max_width / 4.0);
        let bubble_width = (item.max_line_width + 2.0 * padding).min(max_width);
        let min_meta_w = if status { 0.0 } else { 96.0 * s };
        let outer_width = bubble_width.max(min_meta_w).min(max_width);
        let left = if item.role == ROLE_USER {
            w - inset - outer_width
        } else {
            inset
        };
        let meta_h = if status { 0.0 } else { 25.0 * s };
        let line_h = 16.72 * s;
        let lines = item.line_count.max(1) as f64;
        let bubble_h = 2.0 * padding + lines * line_h;
        let bubble_left = if item.role == ROLE_USER {
            left + outer_width - bubble_width
        } else {
            left
        };
        let bubble = [
            bubble_left,
            cursor + meta_h,
            bubble_left + bubble_width,
            cursor + meta_h + bubble_h,
        ];
        out.push(TranscriptItemOut {
            role: item.role,
            left,
            top: cursor,
            width: outer_width,
            bubble,
            padding,
            line_h,
        });
        cursor += meta_h + bubble_h + 13.0 * s;
    }

    let total_height = if out.is_empty() {
        0.0
    } else {
        cursor + 4.0 * s
    };
    Some((out, total_height))
}

/// Geometry descriptor for an already-laid-out transcript item (for visibility & anchoring).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TranscriptBoxItem {
    pub msg_id: u64,
    pub top: f64,
    pub bubble: [f64; 4],
}

/// One visible transcript item translated into region coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VisibleItemOut {
    pub index: u32,
    pub screen_bubble: [f64; 4],
    pub screen_top: f64,
}

/// Scrollbar thumb geometry for `_draw_ai_transcript`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollbarThumb {
    pub visible: bool,
    pub rect: [f64; 4],
}

/// Compute visible transcript items, clamped scroll offset, and scrollbar thumb geometry.
pub fn transcript_view(
    content_height: f64,
    rect: [f64; 4],
    offset: f64,
    scale: f64,
    items: &[TranscriptBoxItem],
) -> (Vec<VisibleItemOut>, f64, ScrollbarThumb) {
    let [x0, y0, x1, y1] = rect;
    let height = (y1 - y0).max(0.0);
    let clamped = scroll_offset(offset, content_height, height);
    let origin = y1 + (content_height - height).max(0.0) - clamped;

    let thumb = if height > 0.0 && content_height > height && scale.is_finite() && scale > 0.0 {
        let thumb_h = (18.0 * scale)
            .max(height * height / content_height)
            .min(height);
        let thumb_y = y0 + (height - thumb_h) * clamped / (content_height - height);
        ScrollbarThumb {
            visible: true,
            rect: [
                x1 - 5.0 * scale,
                thumb_y,
                x1 - 2.0 * scale,
                thumb_y + thumb_h,
            ],
        }
    } else {
        ScrollbarThumb::default()
    };

    if height <= 0.0 || x1 <= x0 {
        return (Vec::new(), clamped, thumb);
    }

    let mut visible = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let [a, top, b, bottom] = item.bubble;
        if origin - item.top <= y0 || origin - bottom >= y1 {
            continue;
        }
        visible.push(VisibleItemOut {
            index: idx as u32,
            screen_bubble: [x0 + a, origin - bottom, x0 + b, origin - top],
            screen_top: origin - item.top,
        });
    }

    (visible, clamped, thumb)
}

/// Keep a surviving visible message in place when the oldest turn is evicted.
pub fn anchored_offset(
    old_height: f64,
    old_rect: [f64; 4],
    old_items: &[TranscriptBoxItem],
    new_height: f64,
    new_rect: [f64; 4],
    new_items: &[TranscriptBoxItem],
    offset: f64,
) -> f64 {
    if !offset.is_finite() || offset == 0.0 {
        return 0.0;
    }
    let (visible, _, _) = transcript_view(old_height, old_rect, offset, 1.0, old_items);
    let new_h = new_rect[3] - new_rect[1];
    for vis in &visible {
        let Some(prev) = old_items.get(vis.index as usize) else {
            continue;
        };
        if let Some(current) = new_items.iter().find(|it| it.msg_id == prev.msg_id) {
            let target = new_rect[3] - (old_rect[3] - vis.screen_top);
            let origin = new_rect[3] + (new_height - new_h).max(0.0);
            return scroll_offset(origin - current.top - target, new_height, new_h);
        }
    }
    scroll_offset(new_height, new_height, new_h)
}

/// Input snapshot for `_ai_review_event`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReviewEventInput {
    pub has_pending: bool,
    pub drawn_matches_pending: bool,
    pub review_fits: bool,
    pub current_focus: u32,
    pub drawn_focus: u32,
    pub composer_focused: bool,
    pub event_key: u32,
    pub event_value: u32,
    pub is_repeat: bool,
    pub inside_transcript: bool,
}

/// Output action for `_ai_review_event`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReviewEventOutput {
    pub handled: bool,
    pub redraw: bool,
    pub next_focus: u32,
    pub clear_composer_focus: bool,
    pub clear_chat_focus: bool,
    pub decision: u32,
}

/// Review keyboard event policy (`_ai_review_event`).
///
/// Security invariants:
/// - Cannot approve without a visible (`drawn_matches_pending && review_fits`),
///   freshly focused Approve button whose focus was actually painted (`drawn_focus == current_focus`).
/// - One fresh focus gesture per decision: focus is cleared when a decision fires.
/// - Repeated key events (`is_repeat` or `event_value != VALUE_PRESS`) never decide.
pub fn eval_review_event(input: ReviewEventInput) -> ReviewEventOutput {
    if !input.has_pending {
        return ReviewEventOutput {
            handled: false,
            redraw: false,
            next_focus: input.current_focus,
            clear_composer_focus: false,
            clear_chat_focus: false,
            decision: DECISION_NONE,
        };
    }

    let visible = input.drawn_matches_pending && input.review_fits;
    let mut next_focus = if visible {
        input.current_focus
    } else {
        FOCUS_NONE
    };

    if is_mouse_button(input.event_key) {
        return ReviewEventOutput {
            handled: false,
            redraw: true,
            next_focus: FOCUS_NONE,
            clear_composer_focus: false,
            clear_chat_focus: false,
            decision: DECISION_NONE,
        };
    }

    if is_wheel(input.event_key) {
        return ReviewEventOutput {
            handled: input.inside_transcript,
            redraw: false,
            next_focus,
            clear_composer_focus: false,
            clear_chat_focus: false,
            decision: DECISION_NONE,
        };
    }

    if !matches!(
        input.event_key,
        KEY_TAB | KEY_RET | KEY_NUMPAD_ENTER | KEY_ESC
    ) {
        return ReviewEventOutput {
            handled: false,
            redraw: false,
            next_focus,
            clear_composer_focus: false,
            clear_chat_focus: false,
            decision: DECISION_NONE,
        };
    }

    if input.event_value != VALUE_PRESS || input.is_repeat {
        return ReviewEventOutput {
            handled: true,
            redraw: false,
            next_focus,
            clear_composer_focus: false,
            clear_chat_focus: false,
            decision: DECISION_NONE,
        };
    }

    let mut clear_composer_focus = false;
    let mut clear_chat_focus = false;
    let mut decision = DECISION_NONE;

    match input.event_key {
        KEY_ESC => {
            next_focus = FOCUS_NONE;
            decision = DECISION_REJECT_DRAWN;
        }
        KEY_TAB if visible => {
            next_focus = if next_focus == FOCUS_REJECT {
                FOCUS_APPROVE
            } else {
                FOCUS_REJECT
            };
            clear_composer_focus = true;
            clear_chat_focus = true;
        }
        KEY_RET | KEY_NUMPAD_ENTER => {
            if input.composer_focused {
                return ReviewEventOutput {
                    handled: false,
                    redraw: false,
                    next_focus,
                    clear_composer_focus: false,
                    clear_chat_focus: false,
                    decision: DECISION_NONE,
                };
            }
            if visible
                && matches!(next_focus, FOCUS_APPROVE | FOCUS_REJECT)
                && input.drawn_focus == next_focus
            {
                let decided_focus = next_focus;
                // One fresh focus gesture per decision.
                next_focus = FOCUS_NONE;
                decision = if decided_focus == FOCUS_APPROVE {
                    DECISION_APPROVE
                } else {
                    DECISION_REJECT_PENDING
                };
            }
        }
        _ => {}
    }

    ReviewEventOutput {
        handled: true,
        redraw: true,
        next_focus,
        clear_composer_focus,
        clear_chat_focus,
        decision,
    }
}

/// Input snapshot for `_ai_transcript_event` (post-review check).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TranscriptEventInput {
    pub panel_open: bool,
    pub has_layout: bool,
    pub inside_transcript: bool,
    pub chat_focus: bool,
    pub event_key: u32,
    pub event_value: u32,
    pub chat_offset: f64,
    pub content_height: f64,
    pub viewport_height: f64,
    pub scale: f64,
}

/// Output action for `_ai_transcript_event`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TranscriptEventOutput {
    pub handled: bool,
    pub redraw: bool,
    pub next_chat_focus: bool,
    pub composer_focus_op: u32,
    pub next_chat_offset: f64,
}

/// Transcript scroll and focus policy (`_ai_transcript_event`, after review check).
pub fn eval_transcript_event(input: TranscriptEventInput) -> TranscriptEventOutput {
    let unchanged = TranscriptEventOutput {
        handled: false,
        redraw: false,
        next_chat_focus: input.chat_focus,
        composer_focus_op: COMPOSER_FOCUS_NO_CHANGE,
        next_chat_offset: input.chat_offset,
    };
    if !input.panel_open
        || !matches!(input.event_value, VALUE_PRESS | VALUE_REPEAT)
        || !input.has_layout
    {
        return unchanged;
    }

    if !input.inside_transcript && is_mouse_button(input.event_key) {
        return TranscriptEventOutput {
            handled: false,
            redraw: true,
            next_chat_focus: false,
            composer_focus_op: COMPOSER_FOCUS_NO_CHANGE,
            next_chat_offset: input.chat_offset,
        };
    }

    let mut offset = input.chat_offset;
    let height = input.viewport_height.max(0.0);

    if is_wheel(input.event_key) && input.inside_transcript {
        let delta = if input.event_key == KEY_WHEELUPMOUSE {
            48.0 * input.scale
        } else {
            -48.0 * input.scale
        };
        offset += delta;
    } else if input.chat_focus {
        if matches!(input.event_key, KEY_ESC | KEY_TAB) {
            return TranscriptEventOutput {
                handled: true,
                redraw: true,
                next_chat_focus: false,
                composer_focus_op: if input.event_key == KEY_TAB {
                    COMPOSER_FOCUS_SET
                } else {
                    COMPOSER_FOCUS_CLEAR
                },
                next_chat_offset: input.chat_offset,
            };
        }
        match scroll_key(
            input.event_key,
            offset,
            input.content_height,
            height,
            input.scale,
        ) {
            Some(new_offset) => offset = new_offset,
            None => {
                return TranscriptEventOutput {
                    handled: !is_pointer_event(input.event_key),
                    redraw: false,
                    next_chat_focus: input.chat_focus,
                    composer_focus_op: COMPOSER_FOCUS_NO_CHANGE,
                    next_chat_offset: input.chat_offset,
                };
            }
        }
    } else {
        return unchanged;
    }

    TranscriptEventOutput {
        handled: true,
        redraw: true,
        next_chat_focus: input.chat_focus,
        composer_focus_op: COMPOSER_FOCUS_NO_CHANGE,
        next_chat_offset: scroll_offset(offset, input.content_height, height),
    }
}

/// Input snapshot for `ai_panel_click`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PanelClickInput {
    pub x: f64,
    pub y: f64,
    pub transcript_rect: [f64; 4],
    pub has_action_pending: bool,
    pub has_approve_rect: bool,
    pub approve_rect: [f64; 4],
    pub has_reject_rect: bool,
    pub reject_rect: [f64; 4],
    pub input_rect: [f64; 4],
    pub send_rect: [f64; 4],
    pub new_rect: [f64; 4],
    pub settings_rect: [f64; 4],
    pub mode_toggle_rect: [f64; 4],
    pub is_sending: bool,
    pub composer_focused: bool,
    pub has_external_hit: bool,
    pub external_hit_action: u32,
}

/// Output routing decision for `ai_panel_click`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PanelClickOutput {
    pub action: u32,
    pub next_chat_focus: bool,
    pub update_chat_focus: bool,
    pub clear_composer_focus: bool,
    pub redraw: bool,
}

/// Hit-routing policy for `ai_panel_click`.
pub fn eval_panel_click(input: PanelClickInput) -> PanelClickOutput {
    let in_transcript = inside_box(input.x, input.y, input.transcript_rect);
    if input.has_action_pending && in_transcript {
        if input.has_approve_rect && inside_box(input.x, input.y, input.approve_rect) {
            return PanelClickOutput {
                action: CLICK_REVIEW_APPROVE,
                next_chat_focus: false,
                update_chat_focus: false,
                clear_composer_focus: false,
                redraw: false,
            };
        }
        if input.has_reject_rect && inside_box(input.x, input.y, input.reject_rect) {
            return PanelClickOutput {
                action: CLICK_REVIEW_REJECT,
                next_chat_focus: false,
                update_chat_focus: false,
                clear_composer_focus: false,
                redraw: false,
            };
        }
        return PanelClickOutput {
            action: CLICK_REVIEW_BODY,
            next_chat_focus: false,
            update_chat_focus: false,
            clear_composer_focus: false,
            redraw: false,
        };
    }

    if in_transcript {
        return PanelClickOutput {
            action: CLICK_TRANSCRIPT,
            next_chat_focus: true,
            update_chat_focus: true,
            clear_composer_focus: true,
            redraw: true,
        };
    }

    // Determine hit target: either caller-provided panel_hit override (for tests that
    // patch ai_assistant.panel_hit) or geometric hit test.
    let hit_action = if input.has_external_hit {
        input.external_hit_action
    } else if inside_box(input.x, input.y, input.input_rect) {
        CLICK_INPUT
    } else if inside_box(input.x, input.y, input.send_rect) {
        CLICK_BUTTON_SEND
    } else if inside_box(input.x, input.y, input.new_rect) {
        CLICK_BUTTON_NEW
    } else if inside_box(input.x, input.y, input.settings_rect) {
        CLICK_BUTTON_SETTINGS
    } else if inside_box(input.x, input.y, input.mode_toggle_rect) {
        CLICK_BUTTON_MODE
    } else {
        CLICK_NONE
    };

    if hit_action == CLICK_NONE {
        return PanelClickOutput {
            action: CLICK_NONE,
            next_chat_focus: false,
            update_chat_focus: true,
            clear_composer_focus: input.composer_focused,
            redraw: input.composer_focused,
        };
    }

    let resolved =
        if hit_action == CLICK_BUTTON_SEND && (input.is_sending || input.has_action_pending) {
            CLICK_BUTTON_CANCEL
        } else {
            hit_action
        };

    PanelClickOutput {
        action: resolved,
        next_chat_focus: false,
        update_chat_focus: true,
        clear_composer_focus: false,
        redraw: true,
    }
}

/// Input for `_draw_ai_panel` chrome geometry and `_ai_settings_anchor`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PanelChromeInput {
    pub scale: f64,
    pub title_rect: [f64; 4],
    pub mode_rect: [f64; 4],
    pub connection_rect: [f64; 4],
    pub input_rect: [f64; 4],
    pub status_rect: [f64; 4],
    pub transcript_width: f64,
    pub region_x: f64,
    pub region_y: f64,
    pub has_settings_rect: bool,
    pub settings_rect: [f64; 4],
    pub window_w: f64,
    pub window_h: f64,
    pub fallback_dx: f64,
    pub fallback_dy: f64,
    pub building: bool,
    pub has_error: bool,
    pub ai_status: u32,
    pub has_action_pending: bool,
}

/// Output chrome geometry for `_draw_ai_panel` and `_ai_settings_anchor`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PanelChromeOutput {
    pub title_visible: bool,
    pub mode_visible: bool,
    pub heading_width: f64,
    pub switch_left: f64,
    pub switch_cy: f64,
    pub thumb_x: f64,
    pub connection_visible: bool,
    pub connection_dot_x: f64,
    pub connection_dot_y: f64,
    pub connection_text_x: f64,
    pub connection_text_w: f64,
    pub input_visible: bool,
    pub send_is_cancel: bool,
    pub status_text_key: u32,
    pub status_max_lines: u32,
    pub settings_anchor_x: f64,
    pub settings_anchor_y: f64,
    pub chat_text_width_normal: f64,
    pub chat_text_width_status: f64,
}

/// Compute `_draw_ai_panel` chrome metrics, `_ai_settings_anchor`, and transcript wrap widths.
pub fn eval_panel_chrome(input: PanelChromeInput) -> PanelChromeOutput {
    let sc = input.scale.max(0.5);
    let title_visible = input.title_rect[3] > input.title_rect[1];
    let mode_visible = title_visible
        && input.mode_rect[2] > input.mode_rect[0]
        && input.mode_rect[3] > input.mode_rect[1];
    let heading_width = (if mode_visible {
        input.mode_rect[0] - 6.0 * sc
    } else {
        input.title_rect[2]
    }) - input.title_rect[0];
    let switch_left = input.mode_rect[2] - 26.0 * sc;
    let switch_cy = (input.mode_rect[1] + input.mode_rect[3]) / 2.0;
    let thumb_x = if input.building {
        input.mode_rect[2] - 9.0 * sc
    } else {
        switch_left + sc
    };

    let connection_visible = input.connection_rect[3] > input.connection_rect[1];
    let connection_dot_x = input.connection_rect[0] + 9.0 * sc;
    let connection_dot_y = input.connection_rect[1] + 10.0 * sc;
    let connection_text_x = input.connection_rect[0] + 24.0 * sc;
    let connection_text_w = input.connection_rect[2] - input.connection_rect[0] - 30.0 * sc;

    let input_visible = (input.input_rect[3] - input.input_rect[1]) >= 34.0 * sc;
    let send_is_cancel = input.ai_status == AI_STATUS_SENDING || input.has_action_pending;

    let status_text_key = if input.has_error {
        STATUS_TEXT_CUSTOM_ERROR
    } else {
        match input.ai_status {
            AI_STATUS_CONNECTED => {
                if input.building {
                    STATUS_TEXT_CONNECTED_BUILD
                } else {
                    STATUS_TEXT_CONNECTED_REVIEW
                }
            }
            AI_STATUS_SENDING => STATUS_TEXT_SENDING,
            AI_STATUS_AWAITING_REVIEW => STATUS_TEXT_AWAITING_REVIEW,
            _ => STATUS_TEXT_DEFAULT,
        }
    };
    let status_h = input.status_rect[3] - input.status_rect[1];
    let status_max_lines = if status_h > 0.0 {
        (status_h / (12.0 * sc)).floor().max(0.0) as u32
    } else {
        0
    };

    let (settings_anchor_x, settings_anchor_y) = if input.has_settings_rect {
        (
            input.region_x + input.settings_rect[0],
            input.region_y + input.settings_rect[3],
        )
    } else {
        (
            input.window_w - input.fallback_dx,
            input.window_h - input.fallback_dy,
        )
    };

    let (chat_text_width_normal, chat_text_width_status) =
        transcript_wrap_widths(input.transcript_width, sc);

    PanelChromeOutput {
        title_visible,
        mode_visible,
        heading_width,
        switch_left,
        switch_cy,
        thumb_x,
        connection_visible,
        connection_dot_x,
        connection_dot_y,
        connection_text_x,
        connection_text_w,
        input_visible,
        send_is_cancel,
        status_text_key,
        status_max_lines,
        settings_anchor_x,
        settings_anchor_y,
        chat_text_width_normal,
        chat_text_width_status,
    }
}
