//! C ABI 1 for AI dock panel policy, transcript scrolling, review-keyboard
//! state machine, and panel chrome layout (#378).
//!
//! Exports:
//! - `narwhal_ui_ai_panel_abi`
//! - `narwhal_ui_ai_panel_tables_v1`
//! - `narwhal_ui_ai_panel_review_event_v1`
//! - `narwhal_ui_ai_panel_transcript_event_v1`
//! - `narwhal_ui_ai_panel_click_v1`
//! - `narwhal_ui_ai_panel_chrome_v1`
//! - `narwhal_ui_ai_panel_transcript_layout_v1`
//! - `narwhal_ui_ai_panel_transcript_view_v1`
//! - `narwhal_ui_ai_panel_anchored_offset_v1`
//!
//! Status codes:
//! - 0: OK
//! - 1: invalid descriptor / pointer / alignment / overlap / size / non-finite / bound
//! - 3: output buffer too short (`*out_count` / `*out_len` receives required length)

use crate::ai_panel::{
    anchored_offset, eval_panel_chrome, eval_panel_click, eval_review_event, eval_transcript_event,
    layout_transcript, scroll_key, scroll_offset, tables_json, transcript_view, PanelChromeInput,
    PanelClickInput, ReviewEventInput, TranscriptBoxItem, TranscriptEventInput, TranscriptItemIn,
    MAX_TRANSCRIPT_ITEMS, TRANSCRIPT_OP_CLAMP_OFFSET, TRANSCRIPT_OP_EVENT,
    TRANSCRIPT_OP_SCROLL_KEY,
};

pub const STATUS_OK: u32 = 0;
pub const STATUS_INVALID: u32 = 1;
pub const STATUS_SHORT: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AiReviewEventReq {
    pub has_pending: u32,
    pub drawn_matches_pending: u32,
    pub review_fits: u32,
    pub current_focus: u32,
    pub drawn_focus: u32,
    pub composer_focused: u32,
    pub event_key: u32,
    pub event_value: u32,
    pub is_repeat: u32,
    pub inside_transcript: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AiReviewEventReply {
    pub handled: u32,
    pub redraw: u32,
    pub next_focus: u32,
    pub clear_composer_focus: u32,
    pub clear_chat_focus: u32,
    pub decision: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AiTranscriptEventReq {
    pub op: u32,
    pub panel_open: u32,
    pub has_layout: u32,
    pub inside_transcript: u32,
    pub chat_focus: u32,
    pub event_key: u32,
    pub event_value: u32,
    pub reserved: u32,
    pub chat_offset: f64,
    pub content_height: f64,
    pub viewport_height: f64,
    pub scale: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AiTranscriptEventReply {
    pub handled: u32,
    pub redraw: u32,
    pub next_chat_focus: u32,
    pub composer_focus_op: u32,
    pub next_chat_offset: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AiPanelClickReq {
    pub x: f64,
    pub y: f64,
    pub transcript_rect: [f64; 4],
    pub approve_rect: [f64; 4],
    pub reject_rect: [f64; 4],
    pub input_rect: [f64; 4],
    pub send_rect: [f64; 4],
    pub new_rect: [f64; 4],
    pub settings_rect: [f64; 4],
    pub mode_toggle_rect: [f64; 4],
    pub has_action_pending: u32,
    pub has_approve_rect: u32,
    pub has_reject_rect: u32,
    pub is_sending: u32,
    pub composer_focused: u32,
    pub has_external_hit: u32,
    pub external_hit_action: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AiPanelClickReply {
    pub action: u32,
    pub next_chat_focus: u32,
    pub update_chat_focus: u32,
    pub clear_composer_focus: u32,
    pub redraw: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AiPanelChromeReq {
    pub scale: f64,
    pub title_rect: [f64; 4],
    pub mode_rect: [f64; 4],
    pub connection_rect: [f64; 4],
    pub input_rect: [f64; 4],
    pub status_rect: [f64; 4],
    pub transcript_width: f64,
    pub region_x: f64,
    pub region_y: f64,
    pub settings_rect: [f64; 4],
    pub window_w: f64,
    pub window_h: f64,
    pub fallback_dx: f64,
    pub fallback_dy: f64,
    pub has_settings_rect: u32,
    pub building: u32,
    pub has_error: u32,
    pub ai_status: u32,
    pub has_action_pending: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AiPanelChromeReply {
    pub heading_width: f64,
    pub switch_left: f64,
    pub switch_cy: f64,
    pub thumb_x: f64,
    pub connection_dot_x: f64,
    pub connection_dot_y: f64,
    pub connection_text_x: f64,
    pub connection_text_w: f64,
    pub settings_anchor_x: f64,
    pub settings_anchor_y: f64,
    pub chat_text_width_normal: f64,
    pub chat_text_width_status: f64,
    pub title_visible: u32,
    pub mode_visible: u32,
    pub connection_visible: u32,
    pub input_visible: u32,
    pub send_is_cancel: u32,
    pub status_text_key: u32,
    pub status_max_lines: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AiTranscriptItemInDesc {
    pub role: u32,
    pub line_count: u32,
    pub max_line_width: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AiTranscriptItemOutDesc {
    pub role: u32,
    pub reserved: u32,
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub bubble: [f64; 4],
    pub padding: f64,
    pub line_h: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AiTranscriptBoxItemDesc {
    pub msg_id: u64,
    pub top: f64,
    pub bubble: [f64; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AiTranscriptViewReq {
    pub content_height: f64,
    pub rect: [f64; 4],
    pub offset: f64,
    pub scale: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AiVisibleItemDesc {
    pub index: u32,
    pub reserved: u32,
    pub screen_bubble: [f64; 4],
    pub screen_top: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AiScrollbarThumbDesc {
    pub visible: u32,
    pub reserved: u32,
    pub rect: [f64; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AiAnchoredOffsetReq {
    pub old_height: f64,
    pub old_rect: [f64; 4],
    pub new_height: f64,
    pub new_rect: [f64; 4],
    pub offset: f64,
}

const _: () = {
    assert!(std::mem::size_of::<AiReviewEventReq>() == 40);
    assert!(std::mem::size_of::<AiReviewEventReply>() == 24);
    assert!(std::mem::size_of::<AiTranscriptEventReq>() == 64);
    assert!(std::mem::size_of::<AiTranscriptEventReply>() == 24);
    assert!(std::mem::size_of::<AiPanelClickReq>() == 304);
    assert!(std::mem::size_of::<AiPanelClickReply>() == 24);
    assert!(std::mem::size_of::<AiPanelChromeReq>() == 280);
    assert!(std::mem::size_of::<AiPanelChromeReply>() == 128);
    assert!(std::mem::size_of::<AiTranscriptItemInDesc>() == 16);
    assert!(std::mem::size_of::<AiTranscriptItemOutDesc>() == 80);
    assert!(std::mem::size_of::<AiTranscriptBoxItemDesc>() == 48);
    assert!(std::mem::size_of::<AiTranscriptViewReq>() == 56);
    assert!(std::mem::size_of::<AiVisibleItemDesc>() == 48);
    assert!(std::mem::size_of::<AiScrollbarThumbDesc>() == 40);
    assert!(std::mem::size_of::<AiAnchoredOffsetReq>() == 88);
};

#[inline]
fn raw_span_is_valid<T>(ptr: *const T, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return false;
    }
    let Some(bytes) = len.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (ptr as usize).checked_add(bytes).is_some()
}

#[inline]
fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((0, 0));
    }
    if ptr.is_null() {
        return None;
    }
    let bytes = len.checked_mul(std::mem::size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

#[inline]
fn rect_is_finite(r: [f64; 4]) -> bool {
    r[0].is_finite() && r[1].is_finite() && r[2].is_finite() && r[3].is_finite()
}

#[no_mangle]
pub extern "C" fn narwhal_ui_ai_panel_abi() -> u32 {
    1
}

/// Write the UTF-8 JSON tables (palettes, role labels, status strings) for the AI panel.
///
/// # Safety
/// - `out_len` must be non-null, aligned, and writable for one `usize`.
/// - For nonzero `out_capacity`, `out_json` must be writable for `out_capacity` bytes
///   and must not overlap `out_len`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_ai_panel_tables_v1(
    out_json: *mut u8,
    out_capacity: usize,
    out_len: *mut usize,
) -> u32 {
    if out_len.is_null()
        || !raw_span_is_valid(out_len, 1)
        || !raw_span_is_valid(out_json, out_capacity)
    {
        return STATUS_INVALID;
    }
    let (Some(r_json), Some(r_len)) = (byte_range(out_json, out_capacity), byte_range(out_len, 1))
    else {
        return STATUS_INVALID;
    };
    if ranges_overlap(r_json, r_len) {
        return STATUS_INVALID;
    }
    let bytes = tables_json().as_bytes();
    out_len.write(bytes.len());
    if out_capacity < bytes.len() {
        return STATUS_SHORT;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_json, bytes.len());
    }
    STATUS_OK
}

/// Evaluate the AI action-review keyboard/pointer policy (`_ai_review_event`).
///
/// # Safety
/// - `req` must be non-null, aligned, and readable for one `AiReviewEventReq`.
/// - `out` must be non-null, aligned, and writable for one `AiReviewEventReply`.
/// - `req` and `out` must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_ai_panel_review_event_v1(
    req: *const AiReviewEventReq,
    req_size: usize,
    out: *mut AiReviewEventReply,
    out_size: usize,
) -> u32 {
    if req.is_null()
        || out.is_null()
        || req_size != std::mem::size_of::<AiReviewEventReq>()
        || out_size != std::mem::size_of::<AiReviewEventReply>()
        || !raw_span_is_valid(req, 1)
        || !raw_span_is_valid(out, 1)
    {
        return STATUS_INVALID;
    }
    let (Some(r_in), Some(r_out)) = (byte_range(req, 1), byte_range(out, 1)) else {
        return STATUS_INVALID;
    };
    if ranges_overlap(r_in, r_out) {
        return STATUS_INVALID;
    }
    let r = req.read();
    let res = eval_review_event(ReviewEventInput {
        has_pending: r.has_pending != 0,
        drawn_matches_pending: r.drawn_matches_pending != 0,
        review_fits: r.review_fits != 0,
        current_focus: r.current_focus,
        drawn_focus: r.drawn_focus,
        composer_focused: r.composer_focused != 0,
        event_key: r.event_key,
        event_value: r.event_value,
        is_repeat: r.is_repeat != 0,
        inside_transcript: r.inside_transcript != 0,
    });
    out.write(AiReviewEventReply {
        handled: u32::from(res.handled),
        redraw: u32::from(res.redraw),
        next_focus: res.next_focus,
        clear_composer_focus: u32::from(res.clear_composer_focus),
        clear_chat_focus: u32::from(res.clear_chat_focus),
        decision: res.decision,
    });
    STATUS_OK
}

/// Evaluate AI transcript scroll/focus events (`op=0`), `scroll_key` (`op=1`),
/// or `scroll_offset` clamp (`op=2`).
///
/// # Safety
/// - `req` must be non-null, aligned, and readable for one `AiTranscriptEventReq`.
/// - `out` must be non-null, aligned, and writable for one `AiTranscriptEventReply`.
/// - `req` and `out` must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_ai_panel_transcript_event_v1(
    req: *const AiTranscriptEventReq,
    req_size: usize,
    out: *mut AiTranscriptEventReply,
    out_size: usize,
) -> u32 {
    if req.is_null()
        || out.is_null()
        || req_size != std::mem::size_of::<AiTranscriptEventReq>()
        || out_size != std::mem::size_of::<AiTranscriptEventReply>()
        || !raw_span_is_valid(req, 1)
        || !raw_span_is_valid(out, 1)
    {
        return STATUS_INVALID;
    }
    let (Some(r_in), Some(r_out)) = (byte_range(req, 1), byte_range(out, 1)) else {
        return STATUS_INVALID;
    };
    if ranges_overlap(r_in, r_out) {
        return STATUS_INVALID;
    }
    let r = req.read();
    if r.reserved != 0
        || !r.chat_offset.is_finite()
        || !r.content_height.is_finite()
        || !r.viewport_height.is_finite()
        || !r.scale.is_finite()
    {
        return STATUS_INVALID;
    }
    let reply = match r.op {
        TRANSCRIPT_OP_EVENT => {
            let res = eval_transcript_event(TranscriptEventInput {
                panel_open: r.panel_open != 0,
                has_layout: r.has_layout != 0,
                inside_transcript: r.inside_transcript != 0,
                chat_focus: r.chat_focus != 0,
                event_key: r.event_key,
                event_value: r.event_value,
                chat_offset: r.chat_offset,
                content_height: r.content_height,
                viewport_height: r.viewport_height,
                scale: r.scale,
            });
            AiTranscriptEventReply {
                handled: u32::from(res.handled),
                redraw: u32::from(res.redraw),
                next_chat_focus: u32::from(res.next_chat_focus),
                composer_focus_op: res.composer_focus_op,
                next_chat_offset: res.next_chat_offset,
            }
        }
        TRANSCRIPT_OP_SCROLL_KEY => match scroll_key(
            r.event_key,
            r.chat_offset,
            r.content_height,
            r.viewport_height,
            r.scale,
        ) {
            Some(off) => AiTranscriptEventReply {
                handled: 1,
                redraw: 1,
                next_chat_focus: r.chat_focus,
                composer_focus_op: 0,
                next_chat_offset: off,
            },
            None => AiTranscriptEventReply {
                handled: 0,
                redraw: 0,
                next_chat_focus: r.chat_focus,
                composer_focus_op: 0,
                next_chat_offset: r.chat_offset,
            },
        },
        TRANSCRIPT_OP_CLAMP_OFFSET => AiTranscriptEventReply {
            handled: 1,
            redraw: 0,
            next_chat_focus: r.chat_focus,
            composer_focus_op: 0,
            next_chat_offset: scroll_offset(r.chat_offset, r.content_height, r.viewport_height),
        },
        _ => return STATUS_INVALID,
    };
    out.write(reply);
    STATUS_OK
}

/// Evaluate AI panel click hit-routing policy (`ai_panel_click`).
///
/// # Safety
/// - `req` must be non-null, aligned, and readable for one `AiPanelClickReq`.
/// - `out` must be non-null, aligned, and writable for one `AiPanelClickReply`.
/// - `req` and `out` must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_ai_panel_click_v1(
    req: *const AiPanelClickReq,
    req_size: usize,
    out: *mut AiPanelClickReply,
    out_size: usize,
) -> u32 {
    if req.is_null()
        || out.is_null()
        || req_size != std::mem::size_of::<AiPanelClickReq>()
        || out_size != std::mem::size_of::<AiPanelClickReply>()
        || !raw_span_is_valid(req, 1)
        || !raw_span_is_valid(out, 1)
    {
        return STATUS_INVALID;
    }
    let (Some(r_in), Some(r_out)) = (byte_range(req, 1), byte_range(out, 1)) else {
        return STATUS_INVALID;
    };
    if ranges_overlap(r_in, r_out) {
        return STATUS_INVALID;
    }
    let r = req.read();
    if r.reserved != 0
        || !r.x.is_finite()
        || !r.y.is_finite()
        || !rect_is_finite(r.transcript_rect)
        || !rect_is_finite(r.approve_rect)
        || !rect_is_finite(r.reject_rect)
        || !rect_is_finite(r.input_rect)
        || !rect_is_finite(r.send_rect)
        || !rect_is_finite(r.new_rect)
        || !rect_is_finite(r.settings_rect)
        || !rect_is_finite(r.mode_toggle_rect)
    {
        return STATUS_INVALID;
    }
    let res = eval_panel_click(PanelClickInput {
        x: r.x,
        y: r.y,
        transcript_rect: r.transcript_rect,
        has_action_pending: r.has_action_pending != 0,
        has_approve_rect: r.has_approve_rect != 0,
        approve_rect: r.approve_rect,
        has_reject_rect: r.has_reject_rect != 0,
        reject_rect: r.reject_rect,
        input_rect: r.input_rect,
        send_rect: r.send_rect,
        new_rect: r.new_rect,
        settings_rect: r.settings_rect,
        mode_toggle_rect: r.mode_toggle_rect,
        is_sending: r.is_sending != 0,
        composer_focused: r.composer_focused != 0,
        has_external_hit: r.has_external_hit != 0,
        external_hit_action: r.external_hit_action,
    });
    out.write(AiPanelClickReply {
        action: res.action,
        next_chat_focus: u32::from(res.next_chat_focus),
        update_chat_focus: u32::from(res.update_chat_focus),
        clear_composer_focus: u32::from(res.clear_composer_focus),
        redraw: u32::from(res.redraw),
        reserved: 0,
    });
    STATUS_OK
}

/// Evaluate AI panel chrome geometry, `_ai_settings_anchor`, and transcript wrap widths.
///
/// # Safety
/// - `req` must be non-null, aligned, and readable for one `AiPanelChromeReq`.
/// - `out` must be non-null, aligned, and writable for one `AiPanelChromeReply`.
/// - `req` and `out` must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_ai_panel_chrome_v1(
    req: *const AiPanelChromeReq,
    req_size: usize,
    out: *mut AiPanelChromeReply,
    out_size: usize,
) -> u32 {
    if req.is_null()
        || out.is_null()
        || req_size != std::mem::size_of::<AiPanelChromeReq>()
        || out_size != std::mem::size_of::<AiPanelChromeReply>()
        || !raw_span_is_valid(req, 1)
        || !raw_span_is_valid(out, 1)
    {
        return STATUS_INVALID;
    }
    let (Some(r_in), Some(r_out)) = (byte_range(req, 1), byte_range(out, 1)) else {
        return STATUS_INVALID;
    };
    if ranges_overlap(r_in, r_out) {
        return STATUS_INVALID;
    }
    let r = req.read();
    if r.reserved != 0
        || !r.scale.is_finite()
        || !rect_is_finite(r.title_rect)
        || !rect_is_finite(r.mode_rect)
        || !rect_is_finite(r.connection_rect)
        || !rect_is_finite(r.input_rect)
        || !rect_is_finite(r.status_rect)
        || !r.transcript_width.is_finite()
        || !r.region_x.is_finite()
        || !r.region_y.is_finite()
        || !rect_is_finite(r.settings_rect)
        || !r.window_w.is_finite()
        || !r.window_h.is_finite()
        || !r.fallback_dx.is_finite()
        || !r.fallback_dy.is_finite()
    {
        return STATUS_INVALID;
    }
    let res = eval_panel_chrome(PanelChromeInput {
        scale: r.scale,
        title_rect: r.title_rect,
        mode_rect: r.mode_rect,
        connection_rect: r.connection_rect,
        input_rect: r.input_rect,
        status_rect: r.status_rect,
        transcript_width: r.transcript_width,
        region_x: r.region_x,
        region_y: r.region_y,
        has_settings_rect: r.has_settings_rect != 0,
        settings_rect: r.settings_rect,
        window_w: r.window_w,
        window_h: r.window_h,
        fallback_dx: r.fallback_dx,
        fallback_dy: r.fallback_dy,
        building: r.building != 0,
        has_error: r.has_error != 0,
        ai_status: r.ai_status,
        has_action_pending: r.has_action_pending != 0,
    });
    out.write(AiPanelChromeReply {
        heading_width: res.heading_width,
        switch_left: res.switch_left,
        switch_cy: res.switch_cy,
        thumb_x: res.thumb_x,
        connection_dot_x: res.connection_dot_x,
        connection_dot_y: res.connection_dot_y,
        connection_text_x: res.connection_text_x,
        connection_text_w: res.connection_text_w,
        settings_anchor_x: res.settings_anchor_x,
        settings_anchor_y: res.settings_anchor_y,
        chat_text_width_normal: res.chat_text_width_normal,
        chat_text_width_status: res.chat_text_width_status,
        title_visible: u32::from(res.title_visible),
        mode_visible: u32::from(res.mode_visible),
        connection_visible: u32::from(res.connection_visible),
        input_visible: u32::from(res.input_visible),
        send_is_cancel: u32::from(res.send_is_cancel),
        status_text_key: res.status_text_key,
        status_max_lines: res.status_max_lines,
        reserved: 0,
    });
    STATUS_OK
}

/// Compute top-down transcript bubble layout from per-message measured widths.
///
/// # Safety
/// - `out_count` and `out_height` must be non-null, aligned, and writable.
/// - For nonzero `item_count`, `items` must be aligned and readable for `item_count` descriptors.
/// - For nonzero `out_capacity`, `out_items` must be aligned and writable for `out_capacity` items.
/// - No output buffer may overlap any input buffer or another output buffer.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_ai_panel_transcript_layout_v1(
    width: f64,
    scale: f64,
    items: *const AiTranscriptItemInDesc,
    item_count: usize,
    out_items: *mut AiTranscriptItemOutDesc,
    out_capacity: usize,
    out_count: *mut usize,
    out_height: *mut f64,
) -> u32 {
    if item_count > MAX_TRANSCRIPT_ITEMS
        || !width.is_finite()
        || !scale.is_finite()
        || out_count.is_null()
        || out_height.is_null()
        || !raw_span_is_valid(out_count, 1)
        || !raw_span_is_valid(out_height, 1)
        || !raw_span_is_valid(items, item_count)
        || !raw_span_is_valid(out_items, out_capacity)
    {
        return STATUS_INVALID;
    }
    let (Some(r_in), Some(r_out), Some(r_cnt), Some(r_h)) = (
        byte_range(items, item_count),
        byte_range(out_items, out_capacity),
        byte_range(out_count, 1),
        byte_range(out_height, 1),
    ) else {
        return STATUS_INVALID;
    };
    if ranges_overlap(r_in, r_out)
        || ranges_overlap(r_in, r_cnt)
        || ranges_overlap(r_in, r_h)
        || ranges_overlap(r_out, r_cnt)
        || ranges_overlap(r_out, r_h)
        || ranges_overlap(r_cnt, r_h)
    {
        return STATUS_INVALID;
    }
    let raw_items = if item_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(items, item_count)
    };
    let mut parsed = Vec::with_capacity(item_count);
    for it in raw_items {
        parsed.push(TranscriptItemIn {
            role: it.role,
            line_count: it.line_count,
            max_line_width: it.max_line_width,
        });
    }
    let Some((laid_out, total_height)) = layout_transcript(width, scale, &parsed) else {
        return STATUS_INVALID;
    };
    out_count.write(laid_out.len());
    out_height.write(total_height);
    if out_capacity < laid_out.len() {
        return STATUS_SHORT;
    }
    for (idx, it) in laid_out.iter().enumerate() {
        out_items.add(idx).write(AiTranscriptItemOutDesc {
            role: it.role,
            reserved: 0,
            left: it.left,
            top: it.top,
            width: it.width,
            bubble: it.bubble,
            padding: it.padding,
            line_h: it.line_h,
        });
    }
    STATUS_OK
}

/// Compute visible transcript items, clamped scroll offset, and scrollbar thumb geometry.
///
/// # Safety
/// - `req`, `out_count`, `out_offset`, and `out_thumb` must be non-null, aligned, and valid.
/// - For nonzero `item_count`, `items` must be aligned and readable.
/// - For nonzero `out_capacity`, `out_visible` must be aligned and writable.
/// - No output buffer may overlap any input buffer or another output buffer.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_ai_panel_transcript_view_v1(
    req: *const AiTranscriptViewReq,
    req_size: usize,
    items: *const AiTranscriptBoxItemDesc,
    item_count: usize,
    out_visible: *mut AiVisibleItemDesc,
    out_capacity: usize,
    out_count: *mut usize,
    out_offset: *mut f64,
    out_thumb: *mut AiScrollbarThumbDesc,
) -> u32 {
    if item_count > MAX_TRANSCRIPT_ITEMS
        || req.is_null()
        || req_size != std::mem::size_of::<AiTranscriptViewReq>()
        || out_count.is_null()
        || out_offset.is_null()
        || out_thumb.is_null()
        || !raw_span_is_valid(req, 1)
        || !raw_span_is_valid(items, item_count)
        || !raw_span_is_valid(out_visible, out_capacity)
        || !raw_span_is_valid(out_count, 1)
        || !raw_span_is_valid(out_offset, 1)
        || !raw_span_is_valid(out_thumb, 1)
    {
        return STATUS_INVALID;
    }
    let (Some(r_req), Some(r_items), Some(r_vis), Some(r_cnt), Some(r_off), Some(r_thumb)) = (
        byte_range(req, 1),
        byte_range(items, item_count),
        byte_range(out_visible, out_capacity),
        byte_range(out_count, 1),
        byte_range(out_offset, 1),
        byte_range(out_thumb, 1),
    ) else {
        return STATUS_INVALID;
    };
    let inputs = [r_req, r_items];
    let outputs = [r_vis, r_cnt, r_off, r_thumb];
    for &inp in &inputs {
        for &outp in &outputs {
            if ranges_overlap(inp, outp) {
                return STATUS_INVALID;
            }
        }
    }
    for i in 0..outputs.len() {
        for j in (i + 1)..outputs.len() {
            if ranges_overlap(outputs[i], outputs[j]) {
                return STATUS_INVALID;
            }
        }
    }

    let r = req.read();
    if !r.content_height.is_finite()
        || !rect_is_finite(r.rect)
        || !r.offset.is_finite()
        || !r.scale.is_finite()
    {
        return STATUS_INVALID;
    }
    let raw_items = if item_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(items, item_count)
    };
    let mut parsed = Vec::with_capacity(item_count);
    for it in raw_items {
        if !it.top.is_finite() || !rect_is_finite(it.bubble) {
            return STATUS_INVALID;
        }
        parsed.push(TranscriptBoxItem {
            msg_id: it.msg_id,
            top: it.top,
            bubble: it.bubble,
        });
    }

    let (visible, clamped, thumb) =
        transcript_view(r.content_height, r.rect, r.offset, r.scale, &parsed);
    out_count.write(visible.len());
    out_offset.write(clamped);
    out_thumb.write(AiScrollbarThumbDesc {
        visible: u32::from(thumb.visible),
        reserved: 0,
        rect: thumb.rect,
    });
    if out_capacity < visible.len() {
        return STATUS_SHORT;
    }
    for (idx, v) in visible.iter().enumerate() {
        out_visible.add(idx).write(AiVisibleItemDesc {
            index: v.index,
            reserved: 0,
            screen_bubble: v.screen_bubble,
            screen_top: v.screen_top,
        });
    }
    STATUS_OK
}

/// Compute eviction-anchored scroll offset between an old and new transcript layout.
///
/// # Safety
/// - `req` and `out_offset` must be non-null, aligned, and valid.
/// - For nonzero `old_count`/`new_count`, `old_items`/`new_items` must be aligned and readable.
/// - `out_offset` must not overlap any input buffer.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_ai_panel_anchored_offset_v1(
    req: *const AiAnchoredOffsetReq,
    req_size: usize,
    old_items: *const AiTranscriptBoxItemDesc,
    old_count: usize,
    new_items: *const AiTranscriptBoxItemDesc,
    new_count: usize,
    out_offset: *mut f64,
) -> u32 {
    if old_count > MAX_TRANSCRIPT_ITEMS
        || new_count > MAX_TRANSCRIPT_ITEMS
        || req.is_null()
        || req_size != std::mem::size_of::<AiAnchoredOffsetReq>()
        || out_offset.is_null()
        || !raw_span_is_valid(req, 1)
        || !raw_span_is_valid(old_items, old_count)
        || !raw_span_is_valid(new_items, new_count)
        || !raw_span_is_valid(out_offset, 1)
    {
        return STATUS_INVALID;
    }
    let (Some(r_req), Some(r_old), Some(r_new), Some(r_out)) = (
        byte_range(req, 1),
        byte_range(old_items, old_count),
        byte_range(new_items, new_count),
        byte_range(out_offset, 1),
    ) else {
        return STATUS_INVALID;
    };
    if ranges_overlap(r_req, r_out) || ranges_overlap(r_old, r_out) || ranges_overlap(r_new, r_out)
    {
        return STATUS_INVALID;
    }

    let r = req.read();
    if !r.old_height.is_finite()
        || !rect_is_finite(r.old_rect)
        || !r.new_height.is_finite()
        || !rect_is_finite(r.new_rect)
        || !r.offset.is_finite()
    {
        return STATUS_INVALID;
    }

    let raw_old = if old_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(old_items, old_count)
    };
    let raw_new = if new_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(new_items, new_count)
    };

    let mut parsed_old = Vec::with_capacity(old_count);
    for it in raw_old {
        if !it.top.is_finite() || !rect_is_finite(it.bubble) {
            return STATUS_INVALID;
        }
        parsed_old.push(TranscriptBoxItem {
            msg_id: it.msg_id,
            top: it.top,
            bubble: it.bubble,
        });
    }
    let mut parsed_new = Vec::with_capacity(new_count);
    for it in raw_new {
        if !it.top.is_finite() || !rect_is_finite(it.bubble) {
            return STATUS_INVALID;
        }
        parsed_new.push(TranscriptBoxItem {
            msg_id: it.msg_id,
            top: it.top,
            bubble: it.bubble,
        });
    }

    let result = anchored_offset(
        r.old_height,
        r.old_rect,
        &parsed_old,
        r.new_height,
        r.new_rect,
        &parsed_new,
        r.offset,
    );
    out_offset.write(result);
    STATUS_OK
}
