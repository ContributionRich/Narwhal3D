use crate::ai_panel::{
    anchored_offset, eval_panel_chrome, eval_panel_click, eval_review_event, eval_transcript_event,
    layout_transcript, scroll_key, scroll_offset, tables_json, transcript_view,
    transcript_wrap_widths, PanelChromeInput, PanelClickInput, ReviewEventInput, TranscriptBoxItem,
    TranscriptEventInput, TranscriptItemIn, AI_STATUS_AWAITING_REVIEW, AI_STATUS_CONNECTED,
    AI_STATUS_OTHER, AI_STATUS_SENDING, CLICK_BUTTON_CANCEL, CLICK_BUTTON_MODE, CLICK_BUTTON_NEW,
    CLICK_BUTTON_SEND, CLICK_BUTTON_SETTINGS, CLICK_INPUT, CLICK_NONE, CLICK_REVIEW_APPROVE,
    CLICK_REVIEW_BODY, CLICK_REVIEW_REJECT, CLICK_TRANSCRIPT, COMPOSER_FOCUS_CLEAR,
    COMPOSER_FOCUS_NO_CHANGE, COMPOSER_FOCUS_SET, DECISION_APPROVE, DECISION_NONE,
    DECISION_REJECT_DRAWN, DECISION_REJECT_PENDING, FOCUS_APPROVE, FOCUS_NONE, FOCUS_REJECT,
    KEY_DOWN_ARROW, KEY_END, KEY_ESC, KEY_HOME, KEY_LEFTMOUSE, KEY_NUMPAD_ENTER, KEY_OTHER,
    KEY_PAGE_DOWN, KEY_PAGE_UP, KEY_RET, KEY_TAB, KEY_UP_ARROW, KEY_WHEELUPMOUSE, ROLE_ASSISTANT,
    ROLE_STATUS, ROLE_USER, STATUS_TEXT_AWAITING_REVIEW, STATUS_TEXT_CONNECTED_BUILD,
    STATUS_TEXT_CONNECTED_REVIEW, STATUS_TEXT_CUSTOM_ERROR, STATUS_TEXT_DEFAULT,
    STATUS_TEXT_SENDING, TRANSCRIPT_OP_CLAMP_OFFSET, TRANSCRIPT_OP_EVENT, TRANSCRIPT_OP_SCROLL_KEY,
    VALUE_OTHER, VALUE_PRESS, VALUE_REPEAT,
};
use crate::ai_panel_ffi::{
    narwhal_ui_ai_panel_abi, narwhal_ui_ai_panel_anchored_offset_v1, narwhal_ui_ai_panel_chrome_v1,
    narwhal_ui_ai_panel_click_v1, narwhal_ui_ai_panel_review_event_v1,
    narwhal_ui_ai_panel_tables_v1, narwhal_ui_ai_panel_transcript_event_v1,
    narwhal_ui_ai_panel_transcript_layout_v1, narwhal_ui_ai_panel_transcript_view_v1,
    AiAnchoredOffsetReq, AiPanelChromeReply, AiPanelChromeReq, AiPanelClickReply, AiPanelClickReq,
    AiReviewEventReply, AiReviewEventReq, AiScrollbarThumbDesc, AiTranscriptBoxItemDesc,
    AiTranscriptEventReply, AiTranscriptEventReq, AiTranscriptItemInDesc, AiTranscriptItemOutDesc,
    AiTranscriptViewReq, AiVisibleItemDesc, STATUS_INVALID, STATUS_OK, STATUS_SHORT,
};
use std::mem::{size_of, MaybeUninit};

fn approx_eq(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9
}

#[test]
fn review_keyboard_cannot_approve_without_visible_fresh_painted_focus() {
    // 1. Fresh Tab focuses Reject first, then second Tab focuses Approve.
    let r1 = eval_review_event(ReviewEventInput {
        has_pending: true,
        drawn_matches_pending: true,
        review_fits: true,
        current_focus: FOCUS_NONE,
        drawn_focus: FOCUS_NONE,
        composer_focused: true,
        event_key: KEY_TAB,
        event_value: VALUE_PRESS,
        is_repeat: false,
        inside_transcript: true,
    });
    assert!(r1.handled && r1.redraw);
    assert_eq!(r1.next_focus, FOCUS_REJECT);
    assert!(r1.clear_composer_focus && r1.clear_chat_focus);
    assert_eq!(r1.decision, DECISION_NONE);

    // 2. Second Tab moves focus to Approve.
    let r2 = eval_review_event(ReviewEventInput {
        has_pending: true,
        drawn_matches_pending: true,
        review_fits: true,
        current_focus: FOCUS_REJECT,
        drawn_focus: FOCUS_REJECT,
        composer_focused: false,
        event_key: KEY_TAB,
        event_value: VALUE_PRESS,
        is_repeat: false,
        inside_transcript: true,
    });
    assert_eq!(r2.next_focus, FOCUS_APPROVE);
    assert_eq!(r2.decision, DECISION_NONE);

    // 3. Enter BEFORE Approve is painted (drawn_focus still FOCUS_REJECT) MUST NOT approve.
    let unpainted = eval_review_event(ReviewEventInput {
        has_pending: true,
        drawn_matches_pending: true,
        review_fits: true,
        current_focus: FOCUS_APPROVE,
        drawn_focus: FOCUS_REJECT,
        composer_focused: false,
        event_key: KEY_RET,
        event_value: VALUE_PRESS,
        is_repeat: false,
        inside_transcript: true,
    });
    assert!(unpainted.handled);
    assert_eq!(unpainted.decision, DECISION_NONE);

    // 4. Enter with NO focus MUST NOT approve.
    let unfocused = eval_review_event(ReviewEventInput {
        has_pending: true,
        drawn_matches_pending: true,
        review_fits: true,
        current_focus: FOCUS_NONE,
        drawn_focus: FOCUS_NONE,
        composer_focused: false,
        event_key: KEY_RET,
        event_value: VALUE_PRESS,
        is_repeat: false,
        inside_transcript: true,
    });
    assert!(unfocused.handled);
    assert_eq!(unfocused.decision, DECISION_NONE);

    // 5. Enter AFTER Approve is painted approves and clears focus (one gesture per decision).
    let approved = eval_review_event(ReviewEventInput {
        has_pending: true,
        drawn_matches_pending: true,
        review_fits: true,
        current_focus: FOCUS_APPROVE,
        drawn_focus: FOCUS_APPROVE,
        composer_focused: false,
        event_key: KEY_RET,
        event_value: VALUE_PRESS,
        is_repeat: false,
        inside_transcript: true,
    });
    assert!(approved.handled && approved.redraw);
    assert_eq!(approved.decision, DECISION_APPROVE);
    assert_eq!(approved.next_focus, FOCUS_NONE);

    // 6. Repeated Enter (is_repeat=true or VALUE_REPEAT) MUST NOT approve.
    let rep1 = eval_review_event(ReviewEventInput {
        has_pending: true,
        drawn_matches_pending: true,
        review_fits: true,
        current_focus: FOCUS_APPROVE,
        drawn_focus: FOCUS_APPROVE,
        composer_focused: false,
        event_key: KEY_RET,
        event_value: VALUE_PRESS,
        is_repeat: true,
        inside_transcript: true,
    });
    assert!(rep1.handled && !rep1.redraw);
    assert_eq!(rep1.decision, DECISION_NONE);

    let rep2 = eval_review_event(ReviewEventInput {
        has_pending: true,
        drawn_matches_pending: true,
        review_fits: true,
        current_focus: FOCUS_APPROVE,
        drawn_focus: FOCUS_APPROVE,
        composer_focused: false,
        event_key: KEY_NUMPAD_ENTER,
        event_value: VALUE_REPEAT,
        is_repeat: false,
        inside_transcript: true,
    });
    assert!(rep2.handled && !rep2.redraw);
    assert_eq!(rep2.decision, DECISION_NONE);
}

#[test]
fn review_keyboard_negative_offscreen_and_stale_card_cannot_approve() {
    // Off-screen / non-fitting review card (review_fits=false):
    // Tab cannot focus, Enter cannot approve, focus is cleared.
    let offscreen_enter = eval_review_event(ReviewEventInput {
        has_pending: true,
        drawn_matches_pending: true,
        review_fits: false,
        current_focus: FOCUS_APPROVE,
        drawn_focus: FOCUS_APPROVE,
        composer_focused: false,
        event_key: KEY_RET,
        event_value: VALUE_PRESS,
        is_repeat: false,
        inside_transcript: true,
    });
    assert!(offscreen_enter.handled);
    assert_eq!(offscreen_enter.decision, DECISION_NONE);
    assert_eq!(offscreen_enter.next_focus, FOCUS_NONE);

    let offscreen_tab = eval_review_event(ReviewEventInput {
        has_pending: true,
        drawn_matches_pending: true,
        review_fits: false,
        current_focus: FOCUS_NONE,
        drawn_focus: FOCUS_NONE,
        composer_focused: false,
        event_key: KEY_TAB,
        event_value: VALUE_PRESS,
        is_repeat: false,
        inside_transcript: true,
    });
    assert!(offscreen_tab.handled);
    assert_eq!(offscreen_tab.next_focus, FOCUS_NONE);

    // Esc still rejects the drawn review even when off-screen / collapsed.
    let offscreen_esc = eval_review_event(ReviewEventInput {
        has_pending: true,
        drawn_matches_pending: true,
        review_fits: false,
        current_focus: FOCUS_NONE,
        drawn_focus: FOCUS_NONE,
        composer_focused: false,
        event_key: KEY_ESC,
        event_value: VALUE_PRESS,
        is_repeat: false,
        inside_transcript: true,
    });
    assert!(offscreen_esc.handled);
    assert_eq!(offscreen_esc.decision, DECISION_REJECT_DRAWN);

    // Stale painted card (drawn_matches_pending=false) clears focus and refuses Enter.
    let stale_enter = eval_review_event(ReviewEventInput {
        has_pending: true,
        drawn_matches_pending: false,
        review_fits: true,
        current_focus: FOCUS_APPROVE,
        drawn_focus: FOCUS_APPROVE,
        composer_focused: false,
        event_key: KEY_RET,
        event_value: VALUE_PRESS,
        is_repeat: false,
        inside_transcript: true,
    });
    assert_eq!(stale_enter.decision, DECISION_NONE);
    assert_eq!(stale_enter.next_focus, FOCUS_NONE);

    // Composer focused: Enter is not claimed by review.
    let composer_enter = eval_review_event(ReviewEventInput {
        has_pending: true,
        drawn_matches_pending: true,
        review_fits: true,
        current_focus: FOCUS_APPROVE,
        drawn_focus: FOCUS_APPROVE,
        composer_focused: true,
        event_key: KEY_RET,
        event_value: VALUE_PRESS,
        is_repeat: false,
        inside_transcript: true,
    });
    assert!(!composer_enter.handled);
    assert_eq!(composer_enter.decision, DECISION_NONE);

    // Reject via Enter on Reject focus returns DECISION_REJECT_PENDING.
    let reject_enter = eval_review_event(ReviewEventInput {
        has_pending: true,
        drawn_matches_pending: true,
        review_fits: true,
        current_focus: FOCUS_REJECT,
        drawn_focus: FOCUS_REJECT,
        composer_focused: false,
        event_key: KEY_RET,
        event_value: VALUE_PRESS,
        is_repeat: false,
        inside_transcript: true,
    });
    assert_eq!(reject_enter.decision, DECISION_REJECT_PENDING);
    assert_eq!(reject_enter.next_focus, FOCUS_NONE);

    // Mouse click clears focus without handling; wheel inside transcript is swallowed.
    let mouse = eval_review_event(ReviewEventInput {
        has_pending: true,
        drawn_matches_pending: true,
        review_fits: true,
        current_focus: FOCUS_APPROVE,
        drawn_focus: FOCUS_APPROVE,
        composer_focused: false,
        event_key: KEY_LEFTMOUSE,
        event_value: VALUE_PRESS,
        is_repeat: false,
        inside_transcript: false,
    });
    assert!(!mouse.handled && mouse.redraw);
    assert_eq!(mouse.next_focus, FOCUS_NONE);

    let wheel_in = eval_review_event(ReviewEventInput {
        has_pending: true,
        drawn_matches_pending: true,
        review_fits: true,
        current_focus: FOCUS_APPROVE,
        drawn_focus: FOCUS_APPROVE,
        composer_focused: false,
        event_key: KEY_WHEELUPMOUSE,
        event_value: VALUE_PRESS,
        is_repeat: false,
        inside_transcript: true,
    });
    assert!(wheel_in.handled);
}

#[test]
fn transcript_scroll_bounds_empty_single_overflow_dpi_1_and_2() {
    for scale in [1.0_f64, 2.0_f64] {
        let vp_h = 180.0 * scale;
        let box_rect = [0.0, 0.0, 179.0 * scale, vp_h];

        // Empty transcript: height=0, offset always clamps to 0, no visible items, no thumb.
        let (empty_items, empty_h) = layout_transcript(179.0 * scale, scale, &[]).unwrap();
        assert!(empty_items.is_empty());
        assert_eq!(empty_h, 0.0);
        for off in [-100.0, 0.0, 500.0, f64::NAN, f64::INFINITY] {
            assert_eq!(scroll_offset(off, empty_h, vp_h), 0.0);
        }
        assert_eq!(scroll_key(KEY_HOME, 0.0, empty_h, vp_h, scale), Some(0.0));
        assert_eq!(
            scroll_key(KEY_PAGE_UP, 0.0, empty_h, vp_h, scale),
            Some(0.0)
        );
        let (vis, clamped, thumb) = transcript_view(empty_h, box_rect, 200.0, scale, &[]);
        assert!(vis.is_empty());
        assert_eq!(clamped, 0.0);
        assert!(!thumb.visible);

        // Single short message: content < viewport => max_scroll == 0.
        let single_in = [TranscriptItemIn {
            role: ROLE_USER,
            line_count: 1,
            max_line_width: 24.0 * scale,
        }];
        let (single_out, single_h) = layout_transcript(179.0 * scale, scale, &single_in).unwrap();
        assert_eq!(single_out.len(), 1);
        assert!(single_h > 0.0 && single_h < vp_h);
        let single_boxes = [TranscriptBoxItem {
            msg_id: 1,
            top: single_out[0].top,
            bubble: single_out[0].bubble,
        }];
        let (vis_s, clamped_s, thumb_s) =
            transcript_view(single_h, box_rect, 999.0, scale, &single_boxes);
        assert_eq!(vis_s.len(), 1);
        assert_eq!(clamped_s, 0.0);
        assert!(!thumb_s.visible);

        // Overflowing transcript: 30 messages, content >> viewport.
        let many_in: Vec<TranscriptItemIn> = (0..30)
            .map(|_| TranscriptItemIn {
                role: ROLE_ASSISTANT,
                line_count: 3,
                max_line_width: 120.0 * scale,
            })
            .collect();
        let (many_out, many_h) = layout_transcript(179.0 * scale, scale, &many_in).unwrap();
        assert!(many_h > vp_h * 5.0);
        let max_scroll = many_h - vp_h;
        assert!(approx_eq(scroll_offset(-10.0, many_h, vp_h), 0.0));
        assert!(approx_eq(
            scroll_offset(many_h + 100.0, many_h, vp_h),
            max_scroll
        ));
        assert!(approx_eq(
            scroll_key(KEY_HOME, 0.0, many_h, vp_h, scale).unwrap(),
            max_scroll
        ));
        assert!(approx_eq(
            scroll_key(KEY_END, max_scroll, many_h, vp_h, scale).unwrap(),
            0.0
        ));
        assert!(approx_eq(
            scroll_key(KEY_UP_ARROW, 0.0, many_h, vp_h, scale).unwrap(),
            48.0 * scale
        ));
        assert!(approx_eq(
            scroll_key(KEY_DOWN_ARROW, 48.0 * scale, many_h, vp_h, scale).unwrap(),
            0.0
        ));
        let expected_page = (16.0 * scale).max(vp_h * 0.9);
        assert!(approx_eq(
            scroll_key(KEY_PAGE_UP, 0.0, many_h, vp_h, scale).unwrap(),
            expected_page
        ));
        assert!(approx_eq(
            scroll_key(KEY_PAGE_DOWN, expected_page, many_h, vp_h, scale).unwrap(),
            0.0
        ));
        assert_eq!(scroll_key(KEY_OTHER, 10.0, many_h, vp_h, scale), None);

        let boxes: Vec<TranscriptBoxItem> = many_out
            .iter()
            .enumerate()
            .map(|(i, it)| TranscriptBoxItem {
                msg_id: (i + 1) as u64,
                top: it.top,
                bubble: it.bubble,
            })
            .collect();
        let (vis_bot, off_bot, thumb_bot) = transcript_view(many_h, box_rect, 0.0, scale, &boxes);
        assert_eq!(off_bot, 0.0);
        assert_eq!(vis_bot.last().unwrap().index, 29);
        assert!(thumb_bot.visible);
        assert!(thumb_bot.rect[1] >= 0.0 && thumb_bot.rect[3] <= vp_h + 1e-9);

        let (vis_top, off_top, thumb_top) =
            transcript_view(many_h, box_rect, many_h, scale, &boxes);
        assert!(approx_eq(off_top, max_scroll));
        assert_eq!(vis_top.first().unwrap().index, 0);
        assert!(thumb_top.visible);
        assert!(approx_eq(thumb_top.rect[3], vp_h));
    }
}

#[test]
fn transcript_event_wheel_focus_and_keys() {
    // Wheel inside transcript scrolls by 48 * scale.
    let w = eval_transcript_event(TranscriptEventInput {
        panel_open: true,
        has_layout: true,
        inside_transcript: true,
        chat_focus: false,
        event_key: KEY_WHEELUPMOUSE,
        event_value: VALUE_PRESS,
        chat_offset: 0.0,
        content_height: 5000.0,
        viewport_height: 400.0,
        scale: 1.0,
    });
    assert!(w.handled && w.redraw);
    assert!(approx_eq(w.next_chat_offset, 48.0));

    // Wheel outside transcript is ignored.
    let w_out = eval_transcript_event(TranscriptEventInput {
        panel_open: true,
        has_layout: true,
        inside_transcript: false,
        chat_focus: false,
        event_key: KEY_WHEELUPMOUSE,
        event_value: VALUE_PRESS,
        chat_offset: 48.0,
        content_height: 5000.0,
        viewport_height: 400.0,
        scale: 1.0,
    });
    assert!(!w_out.handled && !w_out.redraw);

    // Outside click clears chat_focus without claiming the event.
    let blur = eval_transcript_event(TranscriptEventInput {
        panel_open: true,
        has_layout: true,
        inside_transcript: false,
        chat_focus: true,
        event_key: KEY_LEFTMOUSE,
        event_value: VALUE_PRESS,
        chat_offset: 48.0,
        content_height: 5000.0,
        viewport_height: 400.0,
        scale: 1.0,
    });
    assert!(!blur.handled && blur.redraw && !blur.next_chat_focus);

    // TAB while chat_focus moves focus to composer; ESC clears both.
    let tab = eval_transcript_event(TranscriptEventInput {
        panel_open: true,
        has_layout: true,
        inside_transcript: true,
        chat_focus: true,
        event_key: KEY_TAB,
        event_value: VALUE_PRESS,
        chat_offset: 48.0,
        content_height: 5000.0,
        viewport_height: 400.0,
        scale: 1.0,
    });
    assert!(tab.handled && tab.redraw && !tab.next_chat_focus);
    assert_eq!(tab.composer_focus_op, COMPOSER_FOCUS_SET);

    let esc = eval_transcript_event(TranscriptEventInput {
        panel_open: true,
        has_layout: true,
        inside_transcript: true,
        chat_focus: true,
        event_key: KEY_ESC,
        event_value: VALUE_PRESS,
        chat_offset: 48.0,
        content_height: 5000.0,
        viewport_height: 400.0,
        scale: 1.0,
    });
    assert!(esc.handled && esc.redraw && !esc.next_chat_focus);
    assert_eq!(esc.composer_focus_op, COMPOSER_FOCUS_CLEAR);

    // Non-scroll keyboard key while chat_focus is swallowed so it cannot start CAD commands.
    let key_other = eval_transcript_event(TranscriptEventInput {
        panel_open: true,
        has_layout: true,
        inside_transcript: true,
        chat_focus: true,
        event_key: KEY_OTHER,
        event_value: VALUE_PRESS,
        chat_offset: 48.0,
        content_height: 5000.0,
        viewport_height: 400.0,
        scale: 1.0,
    });
    assert!(key_other.handled && !key_other.redraw);
    assert_eq!(key_other.composer_focus_op, COMPOSER_FOCUS_NO_CHANGE);

    // Closed panel or VALUE_OTHER never handles.
    let closed = eval_transcript_event(TranscriptEventInput {
        panel_open: false,
        has_layout: true,
        inside_transcript: true,
        chat_focus: true,
        event_key: KEY_HOME,
        event_value: VALUE_PRESS,
        chat_offset: 0.0,
        content_height: 5000.0,
        viewport_height: 400.0,
        scale: 1.0,
    });
    assert!(!closed.handled);

    let rel = eval_transcript_event(TranscriptEventInput {
        panel_open: true,
        has_layout: true,
        inside_transcript: true,
        chat_focus: true,
        event_key: KEY_HOME,
        event_value: VALUE_OTHER,
        chat_offset: 0.0,
        content_height: 5000.0,
        viewport_height: 400.0,
        scale: 1.0,
    });
    assert!(!rel.handled);
}

#[test]
fn panel_click_and_chrome_routing() {
    let base = PanelClickInput {
        x: 50.0,
        y: 300.0,
        transcript_rect: [10.0, 200.0, 198.0, 600.0],
        has_action_pending: false,
        has_approve_rect: true,
        approve_rect: [20.0, 210.0, 100.0, 240.0],
        has_reject_rect: true,
        reject_rect: [106.0, 210.0, 188.0, 240.0],
        input_rect: [10.0, 100.0, 198.0, 186.0],
        send_rect: [10.0, 60.0, 70.0, 92.0],
        new_rect: [76.0, 60.0, 136.0, 92.0],
        settings_rect: [142.0, 60.0, 198.0, 92.0],
        mode_toggle_rect: [130.0, 650.0, 198.0, 670.0],
        is_sending: false,
        composer_focused: true,
        has_external_hit: false,
        external_hit_action: CLICK_NONE,
    };

    // Transcript click focuses chat and clears composer.
    let tr = eval_panel_click(base);
    assert_eq!(tr.action, CLICK_TRANSCRIPT);
    assert!(tr.next_chat_focus && tr.clear_composer_focus && tr.redraw);

    // Pending review: approve, reject, body.
    let rev_app = eval_panel_click(PanelClickInput {
        x: 50.0,
        y: 220.0,
        has_action_pending: true,
        ..base
    });
    assert_eq!(rev_app.action, CLICK_REVIEW_APPROVE);

    let rev_rej = eval_panel_click(PanelClickInput {
        x: 140.0,
        y: 220.0,
        has_action_pending: true,
        ..base
    });
    assert_eq!(rev_rej.action, CLICK_REVIEW_REJECT);

    let rev_body = eval_panel_click(PanelClickInput {
        x: 50.0,
        y: 400.0,
        has_action_pending: true,
        ..base
    });
    assert_eq!(rev_body.action, CLICK_REVIEW_BODY);

    // Send becomes Cancel while sending or when action is pending.
    let send_idle = eval_panel_click(PanelClickInput {
        x: 30.0,
        y: 70.0,
        ..base
    });
    assert_eq!(send_idle.action, CLICK_BUTTON_SEND);

    let send_busy = eval_panel_click(PanelClickInput {
        x: 30.0,
        y: 70.0,
        is_sending: true,
        ..base
    });
    assert_eq!(send_busy.action, CLICK_BUTTON_CANCEL);

    // Input, New, Settings, Mode, Miss.
    assert_eq!(
        eval_panel_click(PanelClickInput {
            x: 50.0,
            y: 140.0,
            ..base
        })
        .action,
        CLICK_INPUT
    );
    assert_eq!(
        eval_panel_click(PanelClickInput {
            x: 100.0,
            y: 70.0,
            ..base
        })
        .action,
        CLICK_BUTTON_NEW
    );
    assert_eq!(
        eval_panel_click(PanelClickInput {
            x: 160.0,
            y: 70.0,
            ..base
        })
        .action,
        CLICK_BUTTON_SETTINGS
    );
    assert_eq!(
        eval_panel_click(PanelClickInput {
            x: 160.0,
            y: 660.0,
            ..base
        })
        .action,
        CLICK_BUTTON_MODE
    );
    let miss = eval_panel_click(PanelClickInput {
        x: 0.0,
        y: 0.0,
        ..base
    });
    assert_eq!(miss.action, CLICK_NONE);
    assert!(miss.clear_composer_focus && miss.redraw);

    // Chrome & settings anchor.
    let chrome = eval_panel_chrome(PanelChromeInput {
        scale: 1.0,
        title_rect: [10.0, 668.0, 198.0, 691.0],
        mode_rect: [130.0, 668.0, 198.0, 688.0],
        connection_rect: [10.0, 634.0, 198.0, 661.0],
        input_rect: [10.0, 100.0, 198.0, 186.0],
        status_rect: [10.0, 11.0, 198.0, 40.0],
        transcript_width: 188.0,
        region_x: 400.0,
        region_y: 10.0,
        has_settings_rect: true,
        settings_rect: [142.0, 60.0, 198.0, 92.0],
        window_w: 1200.0,
        window_h: 800.0,
        fallback_dx: 240.0,
        fallback_dy: 100.0,
        building: true,
        has_error: false,
        ai_status: AI_STATUS_CONNECTED,
        has_action_pending: false,
    });
    assert!(chrome.title_visible && chrome.mode_visible && chrome.connection_visible);
    assert!(chrome.input_visible && !chrome.send_is_cancel);
    assert_eq!(chrome.status_text_key, STATUS_TEXT_CONNECTED_BUILD);
    assert_eq!(chrome.status_max_lines, 2);
    assert!(approx_eq(chrome.settings_anchor_x, 542.0));
    assert!(approx_eq(chrome.settings_anchor_y, 102.0));
    let (tw_n, tw_s) = transcript_wrap_widths(188.0, 1.0);
    assert!(approx_eq(chrome.chat_text_width_normal, tw_n));
    assert!(approx_eq(chrome.chat_text_width_status, tw_s));

    // Fallback settings anchor and other status keys.
    let chrome_fb = eval_panel_chrome(PanelChromeInput {
        has_settings_rect: false,
        building: false,
        has_error: true,
        ai_status: AI_STATUS_SENDING,
        ..PanelChromeInput {
            scale: 1.0,
            title_rect: [0.0; 4],
            mode_rect: [0.0; 4],
            connection_rect: [0.0; 4],
            input_rect: [0.0; 4],
            status_rect: [0.0; 4],
            transcript_width: 100.0,
            region_x: 0.0,
            region_y: 0.0,
            has_settings_rect: false,
            settings_rect: [0.0; 4],
            window_w: 1200.0,
            window_h: 800.0,
            fallback_dx: 240.0,
            fallback_dy: 100.0,
            building: false,
            has_error: true,
            ai_status: AI_STATUS_SENDING,
            has_action_pending: false,
        }
    });
    assert!(approx_eq(chrome_fb.settings_anchor_x, 960.0));
    assert!(approx_eq(chrome_fb.settings_anchor_y, 700.0));
    assert!(chrome_fb.send_is_cancel);
    assert_eq!(chrome_fb.status_text_key, STATUS_TEXT_CUSTOM_ERROR);

    assert_eq!(
        eval_panel_chrome(PanelChromeInput {
            ai_status: AI_STATUS_CONNECTED,
            building: false,
            ..PanelChromeInput::default()
        })
        .status_text_key,
        STATUS_TEXT_CONNECTED_REVIEW
    );
    assert_eq!(
        eval_panel_chrome(PanelChromeInput {
            ai_status: AI_STATUS_SENDING,
            ..PanelChromeInput::default()
        })
        .status_text_key,
        STATUS_TEXT_SENDING
    );
    assert_eq!(
        eval_panel_chrome(PanelChromeInput {
            ai_status: AI_STATUS_AWAITING_REVIEW,
            ..PanelChromeInput::default()
        })
        .status_text_key,
        STATUS_TEXT_AWAITING_REVIEW
    );
    assert_eq!(
        eval_panel_chrome(PanelChromeInput {
            ai_status: AI_STATUS_OTHER,
            ..PanelChromeInput::default()
        })
        .status_text_key,
        STATUS_TEXT_DEFAULT
    );
}

#[test]
fn parity_against_frozen_pre_retirement_trace() {
    let raw = include_str!("../tests/data/ai_panel_trace.json");
    let v: serde_json::Value = serde_json::from_str(raw).expect("valid trace json");

    // 1. Palettes parity.
    let tables: serde_json::Value = serde_json::from_str(tables_json()).expect("valid tables json");
    assert_eq!(tables["palettes"], v["palettes"]);

    // 2. Transcript layout parity.
    for case in v["transcript_layouts"].as_array().unwrap() {
        let width = case["width"].as_f64().unwrap();
        let scale = case["scale"].as_f64().unwrap();
        let items_in: Vec<TranscriptItemIn> = case["items_in"]
            .as_array()
            .unwrap()
            .iter()
            .map(|it| TranscriptItemIn {
                role: match it["role"].as_str().unwrap() {
                    "user" => ROLE_USER,
                    "assistant" => ROLE_ASSISTANT,
                    "status" => ROLE_STATUS,
                    other => panic!("unexpected role {other}"),
                },
                line_count: it["line_count"].as_u64().unwrap() as u32,
                max_line_width: it["max_line_w"].as_f64().unwrap(),
            })
            .collect();
        let (out, height) = layout_transcript(width, scale, &items_in).unwrap();
        assert!(approx_eq(height, case["height"].as_f64().unwrap()));
        let expected_items = case["items_out"].as_array().unwrap();
        assert_eq!(out.len(), expected_items.len());
        for (got, exp) in out.iter().zip(expected_items.iter()) {
            assert!(approx_eq(got.left, exp["left"].as_f64().unwrap()));
            assert!(approx_eq(got.top, exp["top"].as_f64().unwrap()));
            assert!(approx_eq(got.width, exp["width"].as_f64().unwrap()));
            assert!(approx_eq(got.padding, exp["padding"].as_f64().unwrap()));
            assert!(approx_eq(got.line_h, exp["line_h"].as_f64().unwrap()));
            let eb = exp["bubble"].as_array().unwrap();
            for (k, exp_coord) in eb.iter().enumerate().take(4) {
                assert!(approx_eq(got.bubble[k], exp_coord.as_f64().unwrap()));
            }
        }
    }

    // 3. Scroll key parity.
    for case in v["scroll_keys"].as_array().unwrap() {
        let key = match case["key"].as_str().unwrap() {
            "HOME" => KEY_HOME,
            "END" => KEY_END,
            "PAGE_UP" => KEY_PAGE_UP,
            "UP_ARROW" => KEY_UP_ARROW,
            "PAGE_DOWN" => KEY_PAGE_DOWN,
            "DOWN_ARROW" => KEY_DOWN_ARROW,
            _ => KEY_OTHER,
        };
        let got = scroll_key(
            key,
            case["offset"].as_f64().unwrap(),
            case["content_h"].as_f64().unwrap(),
            case["vp_h"].as_f64().unwrap(),
            case["scale"].as_f64().unwrap(),
        );
        match case["result"].as_f64() {
            Some(exp) => assert!(approx_eq(got.unwrap(), exp)),
            None => assert!(got.is_none()),
        }
    }

    // 4. Anchored offset parity (evicting oldest of 40 messages).
    let items40: Vec<TranscriptItemIn> = (0..40)
        .map(|_| TranscriptItemIn {
            role: ROLE_ASSISTANT,
            line_count: 1,
            max_line_width: 18.0,
        })
        .collect();
    let (old_out, old_h) = layout_transcript(208.0, 1.0, &items40).unwrap();
    let (new_out, new_h) = layout_transcript(208.0, 1.0, &items40).unwrap();
    let old_boxes: Vec<TranscriptBoxItem> = old_out
        .iter()
        .enumerate()
        .map(|(i, it)| TranscriptBoxItem {
            msg_id: (i + 1) as u64,
            top: it.top,
            bubble: it.bubble,
        })
        .collect();
    let new_boxes: Vec<TranscriptBoxItem> = new_out
        .iter()
        .enumerate()
        .map(|(i, it)| TranscriptBoxItem {
            msg_id: (i + 2) as u64,
            top: it.top,
            bubble: it.bubble,
        })
        .collect();
    let box_ev = [0.0, 0.0, 208.0, 200.0];
    for case in v["anchored_cases"].as_array().unwrap() {
        let got = anchored_offset(
            old_h,
            box_ev,
            &old_boxes,
            new_h,
            box_ev,
            &new_boxes,
            case["offset_in"].as_f64().unwrap(),
        );
        assert!(approx_eq(got, case["anchored_out"].as_f64().unwrap()));
    }
}

#[test]
fn ffi_abi_and_safety_guards() {
    assert_eq!(narwhal_ui_ai_panel_abi(), 1);

    // Tables two-pass sizing and overlap rejection.
    let mut needed = 0usize;
    assert_eq!(
        unsafe { narwhal_ui_ai_panel_tables_v1(std::ptr::null_mut(), 0, &mut needed) },
        STATUS_SHORT
    );
    assert!(needed > 100);
    let mut buf = vec![0u8; needed];
    let mut actual = 0usize;
    assert_eq!(
        unsafe { narwhal_ui_ai_panel_tables_v1(buf.as_mut_ptr(), buf.len(), &mut actual) },
        STATUS_OK
    );
    assert_eq!(actual, needed);
    assert_eq!(std::str::from_utf8(&buf).unwrap(), tables_json());
    // Null out_len rejected.
    assert_eq!(
        unsafe { narwhal_ui_ai_panel_tables_v1(buf.as_mut_ptr(), buf.len(), std::ptr::null_mut()) },
        STATUS_INVALID
    );
    // Overlapping out_json and out_len rejected.
    assert_eq!(
        unsafe {
            narwhal_ui_ai_panel_tables_v1(
                (&mut actual as *mut usize).cast::<u8>(),
                size_of::<usize>(),
                &mut actual,
            )
        },
        STATUS_INVALID
    );

    // Review event FFI: valid call, wrong size, null, overlap.
    let rev_req = AiReviewEventReq {
        has_pending: 1,
        drawn_matches_pending: 1,
        review_fits: 1,
        current_focus: FOCUS_APPROVE,
        drawn_focus: FOCUS_APPROVE,
        composer_focused: 0,
        event_key: KEY_RET,
        event_value: VALUE_PRESS,
        is_repeat: 0,
        inside_transcript: 1,
    };
    let mut rev_out = MaybeUninit::<AiReviewEventReply>::uninit();
    assert_eq!(
        unsafe {
            narwhal_ui_ai_panel_review_event_v1(
                &rev_req,
                size_of::<AiReviewEventReq>(),
                rev_out.as_mut_ptr(),
                size_of::<AiReviewEventReply>(),
            )
        },
        STATUS_OK
    );
    let rev_reply = unsafe { rev_out.assume_init() };
    assert_eq!(rev_reply.decision, DECISION_APPROVE);
    assert_eq!(rev_reply.next_focus, FOCUS_NONE);

    assert_eq!(
        unsafe {
            narwhal_ui_ai_panel_review_event_v1(
                &rev_req,
                size_of::<AiReviewEventReq>() - 4,
                rev_out.as_mut_ptr(),
                size_of::<AiReviewEventReply>(),
            )
        },
        STATUS_INVALID
    );
    assert_eq!(
        unsafe {
            narwhal_ui_ai_panel_review_event_v1(
                std::ptr::null(),
                size_of::<AiReviewEventReq>(),
                rev_out.as_mut_ptr(),
                size_of::<AiReviewEventReply>(),
            )
        },
        STATUS_INVALID
    );
    // Overlap between req and out.
    let mut overlap_buf = [0u64; 16];
    assert_eq!(
        unsafe {
            narwhal_ui_ai_panel_review_event_v1(
                overlap_buf.as_ptr().cast(),
                size_of::<AiReviewEventReq>(),
                overlap_buf.as_mut_ptr().cast(),
                size_of::<AiReviewEventReply>(),
            )
        },
        STATUS_INVALID
    );

    // Transcript event FFI (all 3 ops + NaN rejection).
    let mut tr_out = AiTranscriptEventReply::default();
    let tr_req = AiTranscriptEventReq {
        op: TRANSCRIPT_OP_SCROLL_KEY,
        event_key: KEY_HOME,
        chat_offset: 0.0,
        content_height: 1000.0,
        viewport_height: 200.0,
        scale: 1.0,
        ..Default::default()
    };
    assert_eq!(
        unsafe {
            narwhal_ui_ai_panel_transcript_event_v1(
                &tr_req,
                size_of::<AiTranscriptEventReq>(),
                &mut tr_out,
                size_of::<AiTranscriptEventReply>(),
            )
        },
        STATUS_OK
    );
    assert_eq!(tr_out.handled, 1);
    assert!(approx_eq(tr_out.next_chat_offset, 800.0));

    let tr_clamp = AiTranscriptEventReq {
        op: TRANSCRIPT_OP_CLAMP_OFFSET,
        chat_offset: -50.0,
        content_height: 1000.0,
        viewport_height: 200.0,
        scale: 1.0,
        ..Default::default()
    };
    assert_eq!(
        unsafe {
            narwhal_ui_ai_panel_transcript_event_v1(
                &tr_clamp,
                size_of::<AiTranscriptEventReq>(),
                &mut tr_out,
                size_of::<AiTranscriptEventReply>(),
            )
        },
        STATUS_OK
    );
    assert_eq!(tr_out.next_chat_offset, 0.0);

    let tr_nan = AiTranscriptEventReq {
        op: TRANSCRIPT_OP_EVENT,
        chat_offset: f64::NAN,
        ..Default::default()
    };
    assert_eq!(
        unsafe {
            narwhal_ui_ai_panel_transcript_event_v1(
                &tr_nan,
                size_of::<AiTranscriptEventReq>(),
                &mut tr_out,
                size_of::<AiTranscriptEventReply>(),
            )
        },
        STATUS_INVALID
    );

    // Click and Chrome FFI smoke + invalid checks.
    let click_req = AiPanelClickReq::default();
    let mut click_out = AiPanelClickReply::default();
    assert_eq!(
        unsafe {
            narwhal_ui_ai_panel_click_v1(
                &click_req,
                size_of::<AiPanelClickReq>(),
                &mut click_out,
                size_of::<AiPanelClickReply>(),
            )
        },
        STATUS_OK
    );
    let chrome_req = AiPanelChromeReq {
        scale: 1.0,
        transcript_width: 208.0,
        ..Default::default()
    };
    let mut chrome_out = AiPanelChromeReply::default();
    assert_eq!(
        unsafe {
            narwhal_ui_ai_panel_chrome_v1(
                &chrome_req,
                size_of::<AiPanelChromeReq>(),
                &mut chrome_out,
                size_of::<AiPanelChromeReply>(),
            )
        },
        STATUS_OK
    );

    // Transcript layout FFI: valid, short buffer, invalid role.
    let in_items = [AiTranscriptItemInDesc {
        role: ROLE_USER,
        line_count: 1,
        max_line_width: 40.0,
    }];
    let mut out_cnt = 0usize;
    let mut out_h = 0.0_f64;
    assert_eq!(
        unsafe {
            narwhal_ui_ai_panel_transcript_layout_v1(
                208.0,
                1.0,
                in_items.as_ptr(),
                1,
                std::ptr::null_mut(),
                0,
                &mut out_cnt,
                &mut out_h,
            )
        },
        STATUS_SHORT
    );
    assert_eq!(out_cnt, 1);
    let mut out_items = [AiTranscriptItemOutDesc::default(); 1];
    assert_eq!(
        unsafe {
            narwhal_ui_ai_panel_transcript_layout_v1(
                208.0,
                1.0,
                in_items.as_ptr(),
                1,
                out_items.as_mut_ptr(),
                1,
                &mut out_cnt,
                &mut out_h,
            )
        },
        STATUS_OK
    );
    let bad_role = [AiTranscriptItemInDesc {
        role: 99,
        line_count: 1,
        max_line_width: 10.0,
    }];
    assert_eq!(
        unsafe {
            narwhal_ui_ai_panel_transcript_layout_v1(
                208.0,
                1.0,
                bad_role.as_ptr(),
                1,
                out_items.as_mut_ptr(),
                1,
                &mut out_cnt,
                &mut out_h,
            )
        },
        STATUS_INVALID
    );

    // Transcript view & anchored offset FFI.
    let box_items = [AiTranscriptBoxItemDesc {
        msg_id: 7,
        top: out_items[0].top,
        bubble: out_items[0].bubble,
    }];
    let view_req = AiTranscriptViewReq {
        content_height: out_h,
        rect: [0.0, 0.0, 208.0, 300.0],
        offset: 0.0,
        scale: 1.0,
    };
    let mut vis_out = [AiVisibleItemDesc::default(); 1];
    let mut vis_cnt = 0usize;
    let mut clamped = 0.0_f64;
    let mut thumb = AiScrollbarThumbDesc::default();
    assert_eq!(
        unsafe {
            narwhal_ui_ai_panel_transcript_view_v1(
                &view_req,
                size_of::<AiTranscriptViewReq>(),
                box_items.as_ptr(),
                1,
                vis_out.as_mut_ptr(),
                1,
                &mut vis_cnt,
                &mut clamped,
                &mut thumb,
            )
        },
        STATUS_OK
    );
    assert_eq!(vis_cnt, 1);

    let anc_req = AiAnchoredOffsetReq {
        old_height: out_h,
        old_rect: [0.0, 0.0, 208.0, 300.0],
        new_height: out_h,
        new_rect: [0.0, 0.0, 208.0, 300.0],
        offset: 0.0,
    };
    let mut anc_out = -1.0_f64;
    assert_eq!(
        unsafe {
            narwhal_ui_ai_panel_anchored_offset_v1(
                &anc_req,
                size_of::<AiAnchoredOffsetReq>(),
                box_items.as_ptr(),
                1,
                box_items.as_ptr(),
                1,
                &mut anc_out,
            )
        },
        STATUS_OK
    );
    assert_eq!(anc_out, 0.0);
}
