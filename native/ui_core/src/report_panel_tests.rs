//! Independent unit tests, pre-retirement golden parity checks, kerning/epoch tests,
//! and FFI safety negative tests for the Bug Report panel (#363).
//!
//! GPL-3.0-or-later.

use crate::report_panel::{
    click_transition, compute_layout, compute_text_view, count_open, file_rel, format_report,
    github_body, github_issue_url, github_title, hit_test, key_transition, line_at_y, next_number,
    pack_chip_rows, ContextValue, ReportChipPlacement, ReportPanelAction, ReportPanelLayout,
    ReportPanelState, ACTION_BLUR, ACTION_CATEGORY_MENU, ACTION_CHECK, ACTION_COPY, ACTION_EDITED,
    ACTION_FLAG_HAS_TARGET_LINE, ACTION_FLAG_SET_CARET_FROM_POINT, ACTION_FOCUS, ACTION_MOVED,
    ACTION_NONE, ACTION_SUBMIT, CHECK_AI, CHECK_FILE, CHECK_LOG, CHECK_SHOT, CHECK_USAGE,
    EDITOR_OP_BACKSPACE, EDITOR_OP_COPY, EDITOR_OP_CUT, EDITOR_OP_INSERT_CHAR,
    EDITOR_OP_VERTICAL_MOVE, HIT_BOX, HIT_BUTTON, HIT_CATEGORY, HIT_CHECK, HIT_NONE, KEY_BACK,
    KEY_CHAR, KEY_COPY, KEY_CUT, KEY_DOWN, KEY_ESC, KEY_SUBMIT, KEY_UP, STATE_FLAG_DRAGGING,
    STATE_FLAG_HAS_GOAL_X, STATE_FLAG_INCLUDE_AI, STATE_FLAG_INCLUDE_FILE, STATE_FLAG_INCLUDE_LOG,
    STATE_FLAG_INCLUDE_SHOT, STATE_FLAG_MONITOR_USAGE,
};
use crate::report_panel_ffi::{
    narwhal_ui_report_panel_abi, narwhal_ui_report_panel_chip_rows_v1,
    narwhal_ui_report_panel_interact_v1, narwhal_ui_report_panel_layout_v1,
    narwhal_ui_report_panel_text_op_v1, INTERACT_CLICK, INTERACT_DRAG_CHECK, INTERACT_HIT,
    INTERACT_KEY, INTERACT_LINE_AT_Y, INTERACT_RELEASE, INTERACT_TEXT_VIEW, STATUS_INVALID,
    STATUS_OK, STATUS_SHORT,
};
use crate::text_metrics::{TextMetricCache, TextMetricEpoch, TextMetricError};
use serde_json::Value;

#[test]
fn hand_written_markdown_empty_description() {
    let actual = format_report(
        1,
        "2026-12-11 10:00:00",
        "bug",
        "",
        &[],
        None,
        None,
        None,
        None,
        None,
    );
    let expected = concat!(
        "## #1 -- Bug -- 2026-12-11 10:00:00\n",
        "\n",
        "**User report:**\n",
        "\n",
        ">\n",
        "\n",
        "**Context (captured automatically):**\n",
        "\n",
        "\n",
        "**Status:** open\n",
        "\n",
        "---\n",
    );
    assert_eq!(actual, expected);
}

#[test]
fn hand_written_markdown_unicode_and_attachments() {
    let ctx = vec![
        (
            "Command running".to_string(),
            ContextValue::Scalar("Trim".to_string()),
        ),
        (
            "Recent command line (oldest first)".to_string(),
            ContextValue::List(vec!["> Trim".to_string(), "> w9,0,0".to_string()]),
        ),
    ];
    let logs = vec![
        "Traceback (most recent call last):".to_string(),
        "  boom ``` fence".to_string(),
    ];
    let actual = format_report(
        12,
        "2026-12-11 11:00:00",
        "missing",
        "Line 1 café\n\n日本語 😀",
        &ctx,
        Some("shots/0012.png"),
        Some(&logs),
        Some("files/0012.3dm"),
        None,
        Some("{\"status\":\"ok\",\"fence\":\"```\"}"),
    );
    let expected = concat!(
        "## #12 -- Missing feature -- 2026-12-11 11:00:00\n",
        "\n",
        "**User report:**\n",
        "\n",
        "> Line 1 café\n",
        ">\n",
        "> 日本語 😀\n",
        "\n",
        "**Context (captured automatically):**\n",
        "\n",
        "- Command running: Trim\n",
        "- Recent command line (oldest first):\n",
        "    > Trim\n",
        "    > w9,0,0\n",
        "- Screenshot: `shots/0012.png`\n",
        "- Document file: `files/0012.3dm` (a copy, as it was when reported)\n",
        "\n",
        "**Session log (last 2 lines):**\n",
        "\n",
        "```\n",
        "Traceback (most recent call last):\n",
        "  boom ''' fence\n",
        "```\n",
        "\n",
        "**AI diagnostics (structural metadata; no chat text, images or credentials):**\n",
        "\n",
        "```json\n",
        "{\"status\":\"ok\",\"fence\":\"'''\"}\n",
        "```\n",
        "\n",
        "**Status:** open\n",
        "\n",
        "---\n",
    );
    assert_eq!(actual, expected);
}

#[test]
fn golden_parity_against_pre_retirement_python_trace() {
    let raw = include_str!("../tests/data/report_panel_golden.json");
    let golden: Value = serde_json::from_str(raw).expect("valid golden json");

    // 1. Layouts
    let layouts = golden["layouts"].as_array().expect("layouts array");
    assert_eq!(layouts.len(), 5);
    for item in layouts {
        let b = item["body"].as_array().expect("body");
        let body = [
            b[0].as_f64().expect("x0"),
            b[1].as_f64().expect("y0"),
            b[2].as_f64().expect("x1"),
            b[3].as_f64().expect("y1"),
        ];
        let scale = item["scale"].as_f64().expect("scale");
        let got = compute_layout(body, scale);
        let check_rect = |actual: [f64; 4], expected: &Value| {
            let arr = expected.as_array().expect("rect");
            for i in 0..4 {
                assert!((actual[i] - arr[i].as_f64().expect("f64")).abs() < 1e-9);
            }
        };
        check_rect(got.title, &item["title"]);
        check_rect(got.category, &item["category"]);
        check_rect(got.box_rect, &item["box"]);
        check_rect(got.status, &item["status"]);
        check_rect(got.submit, &item["buttons"][0][1]);
        let checks = item["checks"].as_array().expect("checks");
        assert_eq!(checks.len(), 5);
        for (idx, c) in checks.iter().enumerate() {
            check_rect(got.checks[idx], &c[1]);
        }
    }

    // 2. Chip rows
    let chips = golden["chips"].as_array().expect("chips array");
    assert_eq!(chips.len(), 4);
    for item in chips {
        let width = item["width"].as_f64().expect("width");
        let gap = item["gap"].as_f64().expect("gap");
        let pad = item["label_pad"].as_f64().expect("pad");
        let widths: Vec<f64> = item["label_widths"]
            .as_array()
            .expect("label_widths")
            .iter()
            .map(|v| v.as_f64().expect("w"))
            .collect();
        let got = pack_chip_rows(width, &widths, gap, pad);
        let mut flat_expected = Vec::new();
        for (row_idx, row) in item["rows"].as_array().expect("rows").iter().enumerate() {
            for chip in row.as_array().expect("row") {
                flat_expected.push((
                    row_idx as u32,
                    chip[0].as_u64().expect("idx") as u32,
                    chip[1].as_f64().expect("x"),
                    chip[2].as_f64().expect("w"),
                ));
            }
        }
        assert_eq!(got.len(), flat_expected.len());
        for (g, e) in got.iter().zip(flat_expected.iter()) {
            assert_eq!(g.row, e.0);
            assert_eq!(g.index, e.1);
            assert!((g.x - e.2).abs() < 1e-9);
            assert!((g.width - e.3).abs() < 1e-9);
        }
    }

    // 3. Format report cases (byte-for-byte identical)
    let format_cases = golden["format_cases"].as_array().expect("format_cases");
    assert_eq!(format_cases.len(), 5);
    for case in format_cases {
        let args = &case["args"];
        let input_json = serde_json::to_string(args).expect("serialize args");
        let got = crate::report_panel::run_text_op(3, &input_json).expect("format_report");
        let expected = case["expected"].as_str().expect("expected");
        assert_eq!(got, expected, "mismatch in case {}", case["name"]);
    }

    // 4. Numbering & open count
    let num = &golden["numbering"];
    assert_eq!(
        next_number(""),
        num["empty_next"].as_u64().expect("empty_next")
    );
    assert_eq!(
        count_open(""),
        num["empty_open"].as_u64().expect("empty_open")
    );
    let sample_md = num["sample_md"].as_str().expect("sample_md");
    assert_eq!(
        next_number(sample_md),
        num["sample_next"].as_u64().expect("sample_next")
    );
    assert_eq!(
        count_open(sample_md),
        num["sample_open"].as_u64().expect("sample_open")
    );

    // 5. GitHub title / body / url (byte-for-byte identical)
    let gh = &golden["github"];
    for t in gh["titles"].as_array().expect("titles") {
        let got = github_title(
            t["category"].as_str().expect("cat"),
            t["text"].as_str().expect("text"),
        );
        assert_eq!(got, t["expected"].as_str().expect("expected"));
    }
    let body_case = &gh["body"];
    let got_body = github_body(
        body_case["entry"].as_str().expect("entry"),
        body_case["home"].as_str().expect("home"),
    );
    assert_eq!(got_body, body_case["expected"].as_str().expect("expected"));
    for u in gh["urls"].as_array().expect("urls") {
        let got_url = github_issue_url(
            u["category"].as_str().expect("cat"),
            u["text"].as_str().expect("text"),
            u["body"].as_str().expect("body"),
            u["limit"].as_i64().expect("limit"),
        );
        assert_eq!(got_url, u["expected"].as_str().expect("expected"));
    }
}

#[test]
fn kerning_pair_wrap_differs_from_per_char_sum_and_stale_epoch_fails_closed() {
    // Non-additive host metric: each ASCII char is 10.0, but "AV" kerns by -9.0 (so "AV" = 11.0, not 20.0).
    let host_measure = |s: &[u32]| -> Result<f64, ()> {
        let mut total = 10.0 * (s.len() as f64);
        let pairs = s
            .windows(2)
            .filter(|w| *w == [b'A' as u32, b'V' as u32])
            .count();
        total -= 9.0 * (pairs as f64);
        Ok(total)
    };
    let text: Vec<u32> = "AVAVAV next".chars().map(u32::from).collect();
    // Per-char sum of "AVAVAV" is 60.0 (would NOT fit in width 40.0),
    // whereas true host substring width of "AVAVAV" is 60 - 3*9 = 33.0 (DOES fit in width 40.0!).
    let per_char_sum: f64 = text[..6]
        .iter()
        .map(|&c| host_measure(&[c]).unwrap_or(0.0))
        .sum();
    let host_width = host_measure(&text[..6]).expect("host measure");
    assert!(per_char_sum > 40.0 && host_width <= 40.0);

    let ep1 = TextMetricEpoch {
        font_instance: 1,
        font_revision: 1,
        size_bits: 11.0f64.to_bits(),
        dpi_scale_bits: 1.0f64.to_bits(),
        style_revision: 1,
        shaping_epoch: 1,
        text_revision: 1,
        wrap_width_bits: 40.0f64.to_bits(),
    };
    let mut cache = TextMetricCache::new(ep1).expect("cache");
    let spans = cache
        .wrap_spans(ep1, &text, 40.0, host_measure)
        .expect("wrap");
    // "AVAVAV " (len 7) fits on line 0 because rstrip("AVAVAV ") == "AVAVAV" has width 33.0 <= 40.0.
    assert_eq!(spans, vec![(0, 7), (7, 11)]);

    // Changing interface scale produces a new epoch; querying with stale ep1 after set_epoch fails closed.
    let ep2 = TextMetricEpoch {
        dpi_scale_bits: 2.0f64.to_bits(),
        ..ep1
    };
    assert_eq!(cache.set_epoch(ep2), Ok(true));
    assert_eq!(
        cache.wrap_spans(ep1, &text, 40.0, host_measure),
        Err(TextMetricError::StaleEpoch)
    );
}

#[test]
fn interaction_layout_hit_click_key_scroll_and_file_rel() {
    let lay = compute_layout([0.0, 0.0, 200.0, 600.0], 1.0);
    let mut st = ReportPanelState {
        focus: 0,
        flags: STATE_FLAG_INCLUDE_SHOT,
        scroll: 0,
        goal_x: 0.0,
        reserved: 0,
    };

    // Hit & click box
    let bx = lay.box_rect;
    let cx = (bx[0] + bx[2]) * 0.5;
    let cy = (bx[1] + bx[3]) * 0.5;
    assert_eq!(hit_test(&lay, cx, cy), (HIT_BOX, 0));
    let act = click_transition(&lay, &mut st, cx, cy, true, true);
    assert_eq!(act.code, ACTION_FOCUS);
    assert_eq!(act.flags, ACTION_FLAG_SET_CARET_FROM_POINT);
    assert_eq!(st.focus, 1);
    assert_ne!(st.flags & STATE_FLAG_DRAGGING, 0);

    // Hit & click category
    let cat = lay.category;
    assert_eq!(
        hit_test(&lay, (cat[0] + cat[2]) * 0.5, (cat[1] + cat[3]) * 0.5),
        (HIT_CATEGORY, 0)
    );
    let act = click_transition(
        &lay,
        &mut st,
        (cat[0] + cat[2]) * 0.5,
        (cat[1] + cat[3]) * 0.5,
        true,
        false,
    );
    assert_eq!(act.code, ACTION_CATEGORY_MENU);
    assert_eq!(st.focus, 0);

    // Checkboxes
    for (idx, flag) in [
        (CHECK_SHOT, STATE_FLAG_INCLUDE_SHOT),
        (CHECK_LOG, STATE_FLAG_INCLUDE_LOG),
        (CHECK_AI, STATE_FLAG_INCLUDE_AI),
        (CHECK_FILE, STATE_FLAG_INCLUDE_FILE),
        (CHECK_USAGE, STATE_FLAG_MONITOR_USAGE),
    ] {
        let r = lay.checks[idx as usize];
        let mx = (r[0] + r[2]) * 0.5;
        let my = (r[1] + r[3]) * 0.5;
        assert_eq!(hit_test(&lay, mx, my), (HIT_CHECK, idx));
        let before = st.flags & flag;
        let act = click_transition(&lay, &mut st, mx, my, idx != CHECK_LOG, false);
        assert_eq!(act.code, ACTION_CHECK);
        assert_eq!(act.detail, idx);
        if idx == CHECK_LOG {
            assert_eq!(st.flags & flag, before, "log_ok=false leaves log untouched");
            click_transition(&lay, &mut st, mx, my, true, false);
        }
        assert_ne!(st.flags & flag, before);
    }

    // Submit & blur
    let sub = lay.submit;
    assert_eq!(
        hit_test(&lay, (sub[0] + sub[2]) * 0.5, (sub[1] + sub[3]) * 0.5),
        (HIT_BUTTON, 0)
    );
    assert_eq!(
        click_transition(
            &lay,
            &mut st,
            (sub[0] + sub[2]) * 0.5,
            (sub[1] + sub[3]) * 0.5,
            true,
            false
        )
        .code,
        ACTION_SUBMIT
    );
    assert_eq!(hit_test(&lay, 1000.0, 1000.0), (HIT_NONE, 0));
    st.focus = 1;
    assert_eq!(
        click_transition(&lay, &mut st, 1000.0, 1000.0, true, false).code,
        ACTION_BLUR
    );
    assert_eq!(st.focus, 0);
    assert_eq!(
        click_transition(&lay, &mut st, 1000.0, 1000.0, true, false).code,
        ACTION_NONE
    );

    // Key transitions
    assert_eq!(
        key_transition(&mut st, KEY_CHAR, false, 0.0, 0, 1).code,
        ACTION_NONE
    );
    st.focus = 1;
    assert_eq!(
        key_transition(&mut st, KEY_CHAR, false, 0.0, 0, 1).editor_op,
        EDITOR_OP_INSERT_CHAR
    );
    assert_eq!(
        key_transition(&mut st, KEY_BACK, false, 0.0, 0, 1).editor_op,
        EDITOR_OP_BACKSPACE
    );
    assert_eq!(
        key_transition(&mut st, KEY_COPY, false, 0.0, 0, 1).code,
        ACTION_COPY
    );
    assert_eq!(
        key_transition(&mut st, KEY_COPY, false, 0.0, 0, 1).editor_op,
        EDITOR_OP_COPY
    );
    let cut = key_transition(&mut st, KEY_CUT, false, 0.0, 0, 1);
    assert_eq!(cut.code, ACTION_EDITED);
    assert_eq!(cut.editor_op, EDITOR_OP_CUT);
    assert_eq!(
        key_transition(&mut st, KEY_SUBMIT, false, 0.0, 0, 1).code,
        ACTION_SUBMIT
    );

    // Vertical navigation preserves goal_x
    let down = key_transition(&mut st, KEY_DOWN, true, 14.0, 0, 3);
    assert_eq!(down.code, ACTION_MOVED);
    assert_eq!(down.editor_op, EDITOR_OP_VERTICAL_MOVE);
    assert_eq!(down.flags, ACTION_FLAG_HAS_TARGET_LINE);
    assert_eq!(down.result_i64, 1);
    assert!((down.view_x0 - 14.0).abs() < 1e-9);
    assert_ne!(st.flags & STATE_FLAG_HAS_GOAL_X, 0);
    let up = key_transition(&mut st, KEY_UP, true, 99.0, 1, 3);
    assert_eq!(up.result_i64, 0);
    assert!(
        (up.view_x0 - 14.0).abs() < 1e-9,
        "goal_x must be preserved across vertical moves"
    );

    assert_eq!(
        key_transition(&mut st, KEY_ESC, false, 0.0, 0, 1).code,
        ACTION_BLUR
    );
    assert_eq!(st.focus, 0);

    // Text view scroll clamping & line_at_y
    st.scroll = 0;
    let v_end = compute_text_view(bx, 1.0, 59, 60, &mut st);
    assert_eq!(v_end.result_i64 + v_end.view_rows, 60);
    assert_eq!(st.scroll, v_end.result_i64);
    let v_top = compute_text_view(bx, 1.0, 0, 60, &mut st);
    assert_eq!(v_top.result_i64, 0);
    assert_eq!(
        line_at_y(
            0,
            v_top.view_top,
            v_top.view_line_h,
            v_top.view_top - 1.5 * v_top.view_line_h
        ),
        1
    );

    // file_rel
    assert_eq!(file_rel(5, '/'), "files/0005.3dm");
    assert_eq!(file_rel(5, '\\'), "files\\0005.3dm");
}

#[test]
fn ffi_safety_checks_null_alignment_size_overlap_short_and_invalid() {
    assert_eq!(narwhal_ui_report_panel_abi(), 1);

    // 1. layout_v1: null, wrong size, unaligned, non-finite
    let mut lay = ReportPanelLayout::default();
    let mut unaligned_buf = [0u8; 512];
    let unaligned_lay = unsafe { unaligned_buf.as_mut_ptr().add(1) as *mut ReportPanelLayout };
    unsafe {
        assert_eq!(
            narwhal_ui_report_panel_layout_v1(
                0.0,
                0.0,
                200.0,
                600.0,
                1.0,
                std::ptr::null_mut(),
                320
            ),
            STATUS_INVALID
        );
        assert_eq!(
            narwhal_ui_report_panel_layout_v1(0.0, 0.0, 200.0, 600.0, 1.0, &mut lay, 319),
            STATUS_INVALID
        );
        assert_eq!(
            narwhal_ui_report_panel_layout_v1(0.0, 0.0, 200.0, 600.0, 1.0, unaligned_lay, 320),
            STATUS_INVALID
        );
        assert_eq!(
            narwhal_ui_report_panel_layout_v1(f64::NAN, 0.0, 200.0, 600.0, 1.0, &mut lay, 320),
            STATUS_INVALID
        );
        assert_eq!(
            narwhal_ui_report_panel_layout_v1(0.0, 0.0, 200.0, 600.0, 1.0, &mut lay, 320),
            STATUS_OK
        );
    }

    // 2. interact_v1: invalid op, null out_action, overlap between state and out_action, invalid state flags
    let mut st = ReportPanelState::default();
    let mut act = ReportPanelAction::default();
    unsafe {
        assert_eq!(
            narwhal_ui_report_panel_interact_v1(
                99, &lay, 320, &mut st, 32, 0.0, 0.0, 0, 0, 0, &mut act, 64
            ),
            STATUS_INVALID
        );
        assert_eq!(
            narwhal_ui_report_panel_interact_v1(
                INTERACT_HIT,
                &lay,
                320,
                std::ptr::null_mut(),
                0,
                0.0,
                0.0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                64
            ),
            STATUS_INVALID
        );
        // Overlap: pass state pointer aliased inside layout
        let aliased_state = (&lay as *const ReportPanelLayout) as *mut ReportPanelState;
        assert_eq!(
            narwhal_ui_report_panel_interact_v1(
                INTERACT_CLICK,
                &lay,
                320,
                aliased_state,
                32,
                50.0,
                50.0,
                1,
                0,
                0,
                &mut act,
                64
            ),
            STATUS_INVALID
        );
        // Non-finite layout fields are rejected before mutating state or out_action
        let mut bad_lay = lay;
        bad_lay.box_rect[2] = f64::NAN;
        let sentinel_state = ReportPanelState {
            focus: 1,
            flags: STATE_FLAG_INCLUDE_SHOT,
            scroll: 7,
            goal_x: 12.0,
            reserved: 0,
        };
        let sentinel_action = ReportPanelAction {
            code: 99,
            ..Default::default()
        };
        st = sentinel_state;
        act = sentinel_action;
        assert_eq!(
            narwhal_ui_report_panel_interact_v1(
                INTERACT_HIT,
                &bad_lay,
                320,
                std::ptr::null_mut(),
                0,
                50.0,
                50.0,
                0,
                0,
                0,
                &mut act,
                64
            ),
            STATUS_INVALID
        );
        assert_eq!(act, sentinel_action);
        bad_lay.box_rect[2] = lay.box_rect[2];
        bad_lay.checks[2][1] = f64::INFINITY;
        assert_eq!(
            narwhal_ui_report_panel_interact_v1(
                INTERACT_CLICK,
                &bad_lay,
                320,
                &mut st,
                32,
                50.0,
                50.0,
                1,
                0,
                0,
                &mut act,
                64
            ),
            STATUS_INVALID
        );
        assert_eq!(st, sentinel_state);
        assert_eq!(act, sentinel_action);
        assert_eq!(
            narwhal_ui_report_panel_interact_v1(
                INTERACT_TEXT_VIEW,
                &bad_lay,
                320,
                &mut st,
                32,
                1.0,
                0.0,
                0,
                0,
                1,
                &mut act,
                64
            ),
            STATUS_INVALID
        );
        assert_eq!(st, sentinel_state);
        assert_eq!(act, sentinel_action);

        // Invalid state focus > 1
        st.focus = 2;
        assert_eq!(
            narwhal_ui_report_panel_interact_v1(
                INTERACT_DRAG_CHECK,
                std::ptr::null(),
                0,
                &mut st,
                32,
                0.0,
                0.0,
                0,
                0,
                0,
                &mut act,
                64
            ),
            STATUS_INVALID
        );
        st.focus = 1;
        st.flags = STATE_FLAG_DRAGGING;
        assert_eq!(
            narwhal_ui_report_panel_interact_v1(
                INTERACT_DRAG_CHECK,
                std::ptr::null(),
                0,
                &mut st,
                32,
                0.0,
                0.0,
                0,
                0,
                0,
                &mut act,
                64
            ),
            STATUS_OK
        );
        assert_eq!(act.code, 1);
        assert_eq!(
            narwhal_ui_report_panel_interact_v1(
                INTERACT_RELEASE,
                std::ptr::null(),
                0,
                &mut st,
                32,
                0.0,
                0.0,
                0,
                0,
                0,
                &mut act,
                64
            ),
            STATUS_OK
        );
        assert_eq!(st.flags & STATE_FLAG_DRAGGING, 0);
        // INTERACT_LINE_AT_Y rejects line_h <= 0
        assert_eq!(
            narwhal_ui_report_panel_interact_v1(
                INTERACT_LINE_AT_Y,
                std::ptr::null(),
                0,
                &mut st,
                32,
                100.0,
                0.0,
                0,
                0,
                0,
                &mut act,
                64
            ),
            STATUS_INVALID
        );
        // INTERACT_KEY & INTERACT_TEXT_VIEW valid calls
        assert_eq!(
            narwhal_ui_report_panel_interact_v1(
                INTERACT_KEY,
                std::ptr::null(),
                0,
                &mut st,
                32,
                0.0,
                0.0,
                0,
                KEY_CHAR as i64,
                0,
                &mut act,
                64
            ),
            STATUS_OK
        );
        assert_eq!(
            narwhal_ui_report_panel_interact_v1(
                INTERACT_TEXT_VIEW,
                &lay,
                320,
                &mut st,
                32,
                1.0,
                0.0,
                0,
                0,
                1,
                &mut act,
                64
            ),
            STATUS_OK
        );
    }

    // 3. chip_rows_v1: short buffer does not write output, reports required count; NaN rejected
    let widths = [21.0, 56.0, 28.0, 105.0];
    let mut chips = [ReportChipPlacement {
        row: 99,
        index: 99,
        x: -1.0,
        width: -1.0,
    }; 4];
    let mut count: usize = 0;
    unsafe {
        assert_eq!(
            narwhal_ui_report_panel_chip_rows_v1(
                200.0,
                8.0,
                4.0,
                widths.as_ptr(),
                widths.len(),
                chips.as_mut_ptr(),
                2,
                &mut count
            ),
            STATUS_SHORT
        );
        assert_eq!(count, 4);
        assert_eq!(chips[0].row, 99, "short buffer must not partially write");

        let bad_widths = [10.0, f64::INFINITY];
        assert_eq!(
            narwhal_ui_report_panel_chip_rows_v1(
                200.0,
                8.0,
                4.0,
                bad_widths.as_ptr(),
                bad_widths.len(),
                chips.as_mut_ptr(),
                4,
                &mut count
            ),
            STATUS_INVALID
        );
        assert_eq!(
            narwhal_ui_report_panel_chip_rows_v1(
                200.0,
                8.0,
                4.0,
                widths.as_ptr(),
                widths.len(),
                chips.as_mut_ptr(),
                4,
                &mut count
            ),
            STATUS_OK
        );
        assert_eq!(count, 4);
    }

    // 4. text_op_v1: invalid UTF-8, short buffer (zero partial write), overlap, valid round-trip
    let mut out = [0xAAu8; 64];
    let mut out_len: usize = 0;
    let bad_utf8 = [0xFFu8, 0xFEu8];
    let good_md = b"## #7 -- Bug -- t\n\n**Status:** open\n";
    unsafe {
        assert_eq!(
            narwhal_ui_report_panel_text_op_v1(
                0,
                bad_utf8.as_ptr(),
                bad_utf8.len(),
                out.as_mut_ptr(),
                out.len(),
                &mut out_len
            ),
            STATUS_INVALID
        );
        // Overlap input and output
        assert_eq!(
            narwhal_ui_report_panel_text_op_v1(
                0,
                out.as_ptr(),
                4,
                out.as_mut_ptr(),
                out.len(),
                &mut out_len
            ),
            STATUS_INVALID
        );
        // Short buffer
        assert_eq!(
            narwhal_ui_report_panel_text_op_v1(
                0,
                good_md.as_ptr(),
                good_md.len(),
                out.as_mut_ptr(),
                0,
                &mut out_len
            ),
            STATUS_SHORT
        );
        assert_eq!(out_len, 1);
        assert_eq!(out[0], 0xAA, "short buffer must not write output bytes");

        // Success
        assert_eq!(
            narwhal_ui_report_panel_text_op_v1(
                0,
                good_md.as_ptr(),
                good_md.len(),
                out.as_mut_ptr(),
                out.len(),
                &mut out_len
            ),
            STATUS_OK
        );
        assert_eq!(&out[..out_len], b"8");
    }
}
