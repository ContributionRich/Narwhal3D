//! Unit and FFI tests for bounded command-bar layout & immutable revisioned snapshots (#212).

use crate::cmdbar::*;
use crate::cmdbar_ffi::*;
use std::mem::size_of;

fn base_req(op: u32, width: f64, height: f64) -> CmdbarRequest {
    CmdbarRequest {
        op,
        flags: 0,
        width,
        height,
        scale: 1.0,
        line_h: 16.0,
        pad_x: 8.0,
        pad_y: 4.0,
        top_inset: 0.0,
        history_count: 0,
        scroll_offset: 0,
        max_completions: 5,
        prompt_x_offset: 0.0,
        input_x: 0.0,
        selection_x0: 0.0,
        selection_x1: 0.0,
        caret_x: 0.0,
    }
}

fn apply_ok(handle: u64, req: &CmdbarRequest, segs: &[SegmentInput], comps: &[u32]) -> CmdbarReply {
    let mut reply = CmdbarReply::default();
    let rc = unsafe {
        narwhal_ui_cmdbar_apply(
            handle,
            req,
            size_of::<CmdbarRequest>(),
            if segs.is_empty() {
                std::ptr::null()
            } else {
                segs.as_ptr()
            },
            segs.len(),
            if comps.is_empty() {
                std::ptr::null()
            } else {
                comps.as_ptr()
            },
            comps.len(),
            &mut reply,
            size_of::<CmdbarReply>(),
        )
    };
    assert_eq!(rc, 0, "apply failed with rc={rc}");
    reply
}

fn read_all(handle: u64, revision: u64) -> Vec<DrawItem> {
    let mut total = 0usize;
    assert_eq!(
        unsafe { narwhal_ui_cmdbar_read(handle, revision, 0, std::ptr::null_mut(), 0, &mut total) },
        0
    );
    let mut items = vec![DrawItem::default(); total];
    let mut total2 = 0usize;
    assert_eq!(
        unsafe {
            narwhal_ui_cmdbar_read(
                handle,
                revision,
                0,
                items.as_mut_ptr(),
                items.len(),
                &mut total2,
            )
        },
        0
    );
    assert_eq!(total, total2);
    items
}

fn hit_ok(handle: u64, revision: u64, x: f64, y: f64) -> HitResult {
    let mut out = HitResult::default();
    assert_eq!(
        unsafe { narwhal_ui_cmdbar_hit(handle, revision, x, y, &mut out, size_of::<HitResult>()) },
        0
    );
    out
}

fn destroy_ok(handle: u64) {
    let req = CmdbarRequest {
        op: OP_DESTROY,
        ..Default::default()
    };
    let mut reply = CmdbarReply::default();
    assert_eq!(
        unsafe {
            narwhal_ui_cmdbar_apply(
                handle,
                &req,
                size_of::<CmdbarRequest>(),
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                &mut reply,
                size_of::<CmdbarReply>(),
            )
        },
        0
    );
}

#[test]
fn abi_version_and_struct_sizes() {
    assert_eq!(narwhal_ui_cmdbar_abi(), 1);
    assert_eq!(size_of::<CmdbarRequest>(), 128);
    assert_eq!(size_of::<CmdbarReply>(), 120);
    assert_eq!(size_of::<SegmentInput>(), 24);
    assert_eq!(size_of::<DrawItem>(), 80);
    assert_eq!(size_of::<HitResult>(), 56);
}

#[test]
fn resize_and_dpi_scaling_update_geometry_and_revision() {
    let mut req = base_req(OP_CREATE, 640.0, 94.0);
    req.flags = REQ_SCALE_METRICS;
    req.scale = 1.0;
    req.history_count = 10;
    let r1 = apply_ok(0, &req, &[], &[]);
    assert_eq!(r1.revision, 1);
    assert_eq!(r1.effective_scale, 1.0);
    assert_eq!(r1.effective_line_h, 16.0);
    assert_eq!(r1.prompt_y, 4.0);
    // usable = 94 - 8 = 86; 86 // 16 = 5; max_history = 4
    assert_eq!(r1.max_history, 4);
    assert_eq!(r1.visible_history, 4);

    // DPI scale 1.5 with same window height -> line_h = 24, pad_y = 6, usable = 82, 82 // 24 = 3, max_history = 2
    req.op = OP_PUBLISH;
    req.scale = 1.5;
    let r2 = apply_ok(r1.handle, &req, &[], &[]);
    assert_eq!(r2.revision, 2);
    assert_eq!(r2.effective_scale, 1.5);
    assert_eq!(r2.effective_line_h, 24.0);
    assert_eq!(r2.prompt_y, 6.0);
    assert_eq!(r2.max_history, 2);
    assert_eq!(r2.visible_history, 2);

    // Resize taller at DPI 2.0 -> line_h = 32, pad_y = 8, height = 200 -> usable = 184 -> 5 lines -> max_history = 4
    req.scale = 2.0;
    req.height = 200.0;
    let r3 = apply_ok(r1.handle, &req, &[], &[]);
    assert_eq!(r3.revision, 3);
    assert_eq!(r3.effective_line_h, 32.0);
    assert_eq!(r3.prompt_y, 8.0);
    assert_eq!(r3.max_history, 4);

    // Pre-scaled mode (REQ_SCALE_METRICS not set) keeps line_h/pad_x/pad_y verbatim while recording scale.
    req.flags = 0;
    req.scale = 1.25;
    req.line_h = 20.0;
    req.pad_y = 5.0;
    req.height = 110.0;
    let r4 = apply_ok(r1.handle, &req, &[], &[]);
    assert_eq!(r4.revision, 4);
    assert_eq!(r4.effective_line_h, 20.0);
    assert_eq!(r4.prompt_y, 5.0);
    // usable = 100, 100 // 20 = 5, max_history = 4
    assert_eq!(r4.max_history, 4);

    destroy_ok(r1.handle);
}

#[test]
fn scroll_window_ordering_and_resize_clamping() {
    let mut req = base_req(OP_CREATE, 400.0, 94.0);
    req.history_count = 10;
    req.scroll_offset = 0;
    let r1 = apply_ok(0, &req, &[], &[]);
    assert_eq!(
        (
            r1.max_history,
            r1.visible_history,
            r1.max_scroll,
            r1.scroll_offset
        ),
        (4, 4, 6, 0)
    );
    let items1 = read_all(r1.handle, r1.revision);
    let hist1: Vec<(i64, f64)> = items1
        .iter()
        .filter(|it| it.kind == ITEM_HISTORY_ROW)
        .map(|it| (it.index, it.rect[1]))
        .collect();
    // Oldest visible (6) at highest y (68), newest (9) immediately above prompt (20).
    assert_eq!(hist1, vec![(6, 68.0), (7, 52.0), (8, 36.0), (9, 20.0)]);

    // Scroll up 3 lines -> indices 3..=6
    req.op = OP_PUBLISH;
    req.scroll_offset = 3;
    let r2 = apply_ok(r1.handle, &req, &[], &[]);
    assert_eq!(r2.scroll_offset, 3);
    let items2 = read_all(r1.handle, r2.revision);
    let hist2: Vec<i64> = items2
        .iter()
        .filter(|it| it.kind == ITEM_HISTORY_ROW)
        .map(|it| it.index)
        .collect();
    assert_eq!(hist2, vec![3, 4, 5, 6]);

    // Over-scrolling clamps to max_scroll (6) -> indices 0..=3
    req.scroll_offset = 999;
    let r3 = apply_ok(r1.handle, &req, &[], &[]);
    assert_eq!(r3.scroll_offset, 6);
    let items3 = read_all(r1.handle, r3.revision);
    let hist3: Vec<i64> = items3
        .iter()
        .filter(|it| it.kind == ITEM_HISTORY_ROW)
        .map(|it| it.index)
        .collect();
    assert_eq!(hist3, vec![0, 1, 2, 3]);

    // Resize taller so all 10 fit -> max_scroll = 0, scroll_offset clamps to 0.
    req.height = 200.0;
    let r4 = apply_ok(r1.handle, &req, &[], &[]);
    assert_eq!(r4.max_scroll, 0);
    assert_eq!(r4.scroll_offset, 0);
    assert_eq!(r4.visible_history, 10);

    destroy_ok(r1.handle);
}

#[test]
fn clipping_and_draw_hit_identity_for_options_and_completions() {
    // Narrow bar: width = 120, pad_x = 8 -> clip_x = [8, 112]
    let mut req = base_req(OP_CREATE, 120.0, 94.0);
    req.flags = REQ_SHOW_COMPLETIONS;
    req.max_completions = 5;
    let segs = [
        SegmentInput {
            width: 42.0,
            option_index: -1,
            flags: 0,
            reserved: 0,
        }, // [8, 50)
        SegmentInput {
            width: 40.0,
            option_index: 0,
            flags: SEG_ACTIVE_MODE,
            reserved: 0,
        }, // [50, 90) unclipped
        SegmentInput {
            width: 10.0,
            option_index: -1,
            flags: 0,
            reserved: 0,
        }, // [90, 100) gap
        SegmentInput {
            width: 30.0,
            option_index: 1,
            flags: SEG_HOVERED,
            reserved: 0,
        }, // [100, 130) -> clipped to [100, 112)
        SegmentInput {
            width: 30.0,
            option_index: 2,
            flags: 0,
            reserved: 0,
        }, // [130, 160) -> fully clipped out!
    ];
    let comps = [
        COMP_CLICKABLE | COMP_HIGHLIGHTED, // row 0: [20, 36)
        0,                                 // row 1: divider (not clickable) [36, 52)
        COMP_CLICKABLE,                    // row 2: [52, 68)
    ];

    let r = apply_ok(0, &req, &segs, &comps);
    assert_eq!(r.clip_rect, [8.0, 4.0, 112.0, 90.0]);
    assert_eq!(r.visible_completions, 3);

    let items = read_all(r.handle, r.revision);
    let opt_items: Vec<&DrawItem> = items
        .iter()
        .filter(|it| it.kind == ITEM_OPTION_SEGMENT)
        .collect();
    // Option 2 is completely clipped out and absent from BOTH draw and hit.
    assert_eq!(opt_items.len(), 2);
    assert_eq!(opt_items[0].index, 0);
    assert_eq!(opt_items[0].rect, [50.0, 4.0, 90.0, 20.0]);
    assert_eq!(opt_items[0].flags & ITEM_FLAG_CLIPPED, 0);
    assert_ne!(opt_items[0].flags & ITEM_FLAG_ACTIVE_MODE, 0);

    assert_eq!(opt_items[1].index, 1);
    assert_eq!(opt_items[1].rect, [100.0, 4.0, 112.0, 20.0]);
    assert_eq!(opt_items[1].unclipped_rect, [100.0, 4.0, 130.0, 20.0]);
    assert_ne!(opt_items[1].flags & ITEM_FLAG_CLIPPED, 0);
    assert_ne!(opt_items[1].flags & ITEM_FLAG_HIGHLIGHTED, 0);

    // Draw/hit identity: every clickable option and completion hits identically to its drawn rect.
    for (idx, item) in items.iter().enumerate() {
        let cx = (item.rect[0] + item.rect[2]) * 0.5;
        let cy = (item.rect[1] + item.rect[3]) * 0.5;
        match item.kind {
            ITEM_OPTION_SEGMENT => {
                let h = hit_ok(r.handle, r.revision, cx, cy);
                assert_eq!(h.kind, HIT_OPTION);
                assert_eq!(h.index, item.index);
                assert_eq!(h.item_index, idx as u64);
                assert_eq!(h.rect, item.rect);
            }
            ITEM_COMPLETION_ROW => {
                let h = hit_ok(r.handle, r.revision, cx, cy);
                if item.flags & ITEM_FLAG_CLICKABLE != 0 {
                    assert_eq!(h.kind, HIT_COMPLETION);
                    assert_eq!(h.index, item.index);
                } else {
                    // Blank-line divider is not clickable; consumed on background.
                    assert_eq!(h.kind, HIT_BACKGROUND);
                    assert_eq!(h.index, -1);
                }
                assert_eq!(h.item_index, idx as u64);
                assert_eq!(h.rect, item.rect);
            }
            _ => {}
        }
    }

    // Pointer boundary checks on clipped option 1 [100, 112) x [4, 20):
    assert_eq!(hit_ok(r.handle, r.revision, 100.0, 4.0).kind, HIT_OPTION);
    assert_eq!(hit_ok(r.handle, r.revision, 100.0, 4.0).index, 1);
    assert_eq!(
        hit_ok(r.handle, r.revision, 111.999, 19.999).kind,
        HIT_OPTION
    );
    // Exact right edge 112.0 is outside clip_rect -> background, NOT option 1!
    assert_eq!(
        hit_ok(r.handle, r.revision, 112.0, 10.0).kind,
        HIT_BACKGROUND
    );
    // Past clip at 115.0 (inside unclipped [100, 130) but clipped away) -> background, NOT option 1!
    assert_eq!(
        hit_ok(r.handle, r.revision, 115.0, 10.0).kind,
        HIT_BACKGROUND
    );
    // Exact top edge 20.0 belongs to completion row 0 [20, 36), NOT option 1!
    let top_edge = hit_ok(r.handle, r.revision, 105.0, 20.0);
    assert_eq!(top_edge.kind, HIT_COMPLETION);
    assert_eq!(top_edge.index, 0);
    // Gap [90, 100) on prompt line -> prompt line, NOT option!
    assert_eq!(
        hit_ok(r.handle, r.revision, 95.0, 10.0).kind,
        HIT_PROMPT_LINE
    );
    // Outside region bounds -> HIT_OUTSIDE
    assert_eq!(hit_ok(r.handle, r.revision, -0.001, 10.0).kind, HIT_OUTSIDE);
    assert_eq!(hit_ok(r.handle, r.revision, 120.0, 10.0).kind, HIT_OUTSIDE);
    assert_eq!(hit_ok(r.handle, r.revision, 10.0, -1.0).kind, HIT_OUTSIDE);
    assert_eq!(hit_ok(r.handle, r.revision, 10.0, 94.0).kind, HIT_OUTSIDE);

    destroy_ok(r.handle);
}

#[test]
fn stale_snapshot_and_closed_handle_rejected_for_read_and_hit() {
    let mut req = base_req(OP_CREATE, 400.0, 94.0);
    let r1 = apply_ok(0, &req, &[], &[]);
    assert_eq!(r1.revision, 1);

    // Publish revision 2
    req.op = OP_PUBLISH;
    req.width = 500.0;
    let r2 = apply_ok(r1.handle, &req, &[], &[]);
    assert_eq!(r2.revision, 2);

    // Stale revision 1 rejected on both read and hit
    let mut total = 99usize;
    assert_eq!(
        unsafe {
            narwhal_ui_cmdbar_read(
                r1.handle,
                r1.revision,
                0,
                std::ptr::null_mut(),
                0,
                &mut total,
            )
        },
        2
    );
    assert_eq!(total, 99, "stale read must not write output");

    let mut hit = HitResult::default();
    assert_eq!(
        unsafe {
            narwhal_ui_cmdbar_hit(
                r1.handle,
                r1.revision,
                10.0,
                10.0,
                &mut hit,
                size_of::<HitResult>(),
            )
        },
        2
    );

    // Future revision 3 rejected
    assert_eq!(
        unsafe {
            narwhal_ui_cmdbar_hit(r1.handle, 3, 10.0, 10.0, &mut hit, size_of::<HitResult>())
        },
        2
    );

    // Current revision 2 succeeds
    assert_eq!(
        unsafe {
            narwhal_ui_cmdbar_hit(
                r1.handle,
                r2.revision,
                10.0,
                10.0,
                &mut hit,
                size_of::<HitResult>(),
            )
        },
        0
    );

    // Destroy handle -> subsequent read/hit/destroy rejected with 2
    destroy_ok(r1.handle);
    assert_eq!(
        unsafe {
            narwhal_ui_cmdbar_read(
                r1.handle,
                r2.revision,
                0,
                std::ptr::null_mut(),
                0,
                &mut total,
            )
        },
        2
    );
    assert_eq!(
        unsafe {
            narwhal_ui_cmdbar_hit(
                r1.handle,
                r2.revision,
                10.0,
                10.0,
                &mut hit,
                size_of::<HitResult>(),
            )
        },
        2
    );
    let dreq = CmdbarRequest {
        op: OP_DESTROY,
        ..Default::default()
    };
    let mut dreply = CmdbarReply::default();
    assert_eq!(
        unsafe {
            narwhal_ui_cmdbar_apply(
                r1.handle,
                &dreq,
                size_of::<CmdbarRequest>(),
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                &mut dreply,
                size_of::<CmdbarReply>(),
            )
        },
        2
    );
}

#[test]
fn invalid_arguments_rejected_without_mutating_snapshot() {
    let req = base_req(OP_CREATE, 400.0, 94.0);
    let r1 = apply_ok(0, &req, &[], &[]);
    let mut out = CmdbarReply::default();

    // Bad op, bad scale, NaN width, reversed selection, bad segment reserved, bad completion flag
    let mut bad_cases = Vec::new();
    let mut b1 = base_req(99, 400.0, 94.0);
    bad_cases.push((b1, None, None));
    b1 = base_req(OP_PUBLISH, 400.0, 94.0);
    b1.scale = 0.0;
    bad_cases.push((b1, None, None));
    b1 = base_req(OP_PUBLISH, f64::NAN, 94.0);
    bad_cases.push((b1, None, None));
    b1 = base_req(OP_PUBLISH, 400.0, 94.0);
    b1.flags = REQ_HAS_SELECTION;
    b1.selection_x0 = 20.0;
    b1.selection_x1 = 10.0;
    bad_cases.push((b1, None, None));
    b1 = base_req(OP_PUBLISH, 400.0, 94.0);
    bad_cases.push((
        b1,
        Some(SegmentInput {
            width: 10.0,
            option_index: 0,
            flags: 0,
            reserved: 1,
        }),
        None,
    ));
    bad_cases.push((b1, None, Some(0x80u32)));

    for (breq, bseg, bcomp) in bad_cases {
        let segs: Vec<SegmentInput> = bseg.into_iter().collect();
        let comps: Vec<u32> = bcomp.into_iter().collect();
        let rc = unsafe {
            narwhal_ui_cmdbar_apply(
                r1.handle,
                &breq,
                size_of::<CmdbarRequest>(),
                if segs.is_empty() {
                    std::ptr::null()
                } else {
                    segs.as_ptr()
                },
                segs.len(),
                if comps.is_empty() {
                    std::ptr::null()
                } else {
                    comps.as_ptr()
                },
                comps.len(),
                &mut out,
                size_of::<CmdbarReply>(),
            )
        };
        assert_eq!(rc, 1);
    }

    // NaN/Inf coordinates rejected by hit
    let mut hit = HitResult::default();
    for (x, y) in [
        (f64::NAN, 5.0),
        (5.0, f64::INFINITY),
        (f64::NEG_INFINITY, 5.0),
    ] {
        assert_eq!(
            unsafe {
                narwhal_ui_cmdbar_hit(
                    r1.handle,
                    r1.revision,
                    x,
                    y,
                    &mut hit,
                    size_of::<HitResult>(),
                )
            },
            1
        );
    }

    // Original revision 1 must remain completely intact!
    assert_eq!(
        hit_ok(r1.handle, r1.revision, 10.0, 10.0).kind,
        HIT_PROMPT_LINE
    );
    destroy_ok(r1.handle);
}

#[test]
fn top_inset_and_selection_caret_rects_respect_clip() {
    let mut req = base_req(OP_CREATE, 200.0, 120.0);
    req.top_inset = 30.0; // bar_h = 90 -> clip_y = [4, 86]
    req.flags = REQ_INPUT_ACTIVE | REQ_HAS_SELECTION;
    req.input_x = 100.0;
    req.selection_x0 = 10.0;
    req.selection_x1 = 150.0; // unclipped [110, 250) -> clipped to [110, 192)
    req.caret_x = 20.0; // [120, 121.5)
    let r = apply_ok(0, &req, &[], &[]);
    assert_eq!(r.clip_rect, [8.0, 4.0, 192.0, 86.0]);
    let items = read_all(r.handle, r.revision);
    let sel = items
        .iter()
        .find(|it| it.kind == ITEM_SELECTION_RECT)
        .unwrap();
    assert_eq!(sel.rect, [110.0, 4.0, 192.0, 20.0]);
    assert_ne!(sel.flags & ITEM_FLAG_CLIPPED, 0);
    let caret = items.iter().find(|it| it.kind == ITEM_CARET_RECT).unwrap();
    assert_eq!(caret.rect, [120.0, 4.0, 121.5, 20.0]);
    assert_eq!(caret.flags & ITEM_FLAG_CLIPPED, 0);
    destroy_ok(r.handle);
}

fn rect_inside(inner: Rect, outer: Rect) -> bool {
    inner[0] >= outer[0] && inner[1] >= outer[1] && inner[2] <= outer[2] && inner[3] <= outer[3]
}

#[test]
fn console_layout_three_options_active_mode_caret_selection_at_scale_1_and_2() {
    for scale in [1.0f64, 2.0f64] {
        let width = 800.0 * scale;
        let tab_row_h = 78.0 * scale;
        let margin = 5.0 * scale;
        let console_panel_h = 65.0 * scale;
        let height = tab_row_h + console_panel_h;
        let opt_band_h = 16.0 * scale;
        let input_font = 14.0 * scale;
        let trailing_space = 7.0 * scale;

        let mut req = CmdbarRequest {
            op: OP_CREATE,
            flags: REQ_CONSOLE_LAYOUT | REQ_INPUT_ACTIVE | REQ_HAS_SELECTION,
            width,
            height,
            scale,
            line_h: opt_band_h,
            pad_x: margin,
            pad_y: input_font,
            top_inset: tab_row_h,
            history_count: 5,
            scroll_offset: 0,
            max_completions: 0,
            prompt_x_offset: trailing_space,
            input_x: 0.0,
            selection_x0: 14.0 * scale,
            selection_x1: 42.0 * scale,
            caret_x: 28.0 * scale,
        };

        let segs = [
            SegmentInput {
                width: 63.0 * scale,
                option_index: -1,
                flags: 0,
                reserved: 0,
            }, // "Radius ( "
            SegmentInput {
                width: 91.0 * scale,
                option_index: 0,
                flags: 0,
                reserved: 0,
            }, // "Deformable=No"
            SegmentInput {
                width: 14.0 * scale,
                option_index: -1,
                flags: 0,
                reserved: 0,
            }, // "  "
            SegmentInput {
                width: 42.0 * scale,
                option_index: 1,
                flags: SEG_ACTIVE_MODE,
                reserved: 0,
            }, // "2Point" (active mode)
            SegmentInput {
                width: 14.0 * scale,
                option_index: -1,
                flags: 0,
                reserved: 0,
            }, // "  "
            SegmentInput {
                width: 42.0 * scale,
                option_index: 2,
                flags: SEG_HOVERED,
                reserved: 0,
            }, // "3Point" (hovered)
            SegmentInput {
                width: 21.0 * scale,
                option_index: -1,
                flags: 0,
                reserved: 0,
            }, // " ):"
        ];

        let r = apply_ok(0, &req, &segs, &[]);
        let items = read_all(r.handle, r.revision);

        let expected_box = [margin, margin, width - margin, height - tab_row_h - margin];
        let console_h = expected_box[3] - expected_box[1];
        let expected_prompt_y = margin + console_h * 0.25 - CONSOLE_PROMPT_DROP * scale;
        let expected_hist_y = margin + console_h * 0.75 - CONSOLE_PROMPT_DROP * scale;
        let expected_text_x0 = margin + CONSOLE_TEXT_PAD_X * scale;

        assert_eq!(r.clip_rect, expected_box);
        assert_eq!(r.prompt_y, expected_prompt_y);
        assert_eq!(r.max_history, 1);
        assert_eq!(r.visible_history, 1);
        assert_eq!(r.visible_completions, 0);

        let cbox = items
            .iter()
            .find(|it| it.kind == ITEM_CONSOLE_BOX)
            .expect("console box item");
        assert_eq!(cbox.rect, expected_box);

        let focus = items
            .iter()
            .find(|it| it.kind == ITEM_FOCUS_LINE)
            .expect("focus line item");
        assert_eq!(
            focus.rect,
            [
                2.0 * margin,
                margin + CONSOLE_FOCUS_INSET_Y * scale,
                width - 2.0 * margin,
                margin + (CONSOLE_FOCUS_INSET_Y + CONSOLE_FOCUS_HEIGHT) * scale,
            ]
        );
        assert!(rect_inside(focus.rect, cbox.rect));

        let hist: Vec<&DrawItem> = items
            .iter()
            .filter(|it| it.kind == ITEM_HISTORY_ROW)
            .collect();
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].index, 4);
        assert_eq!(hist[0].rect[0], expected_text_x0);
        assert_eq!(hist[0].rect[1], expected_hist_y);

        let text_segs: Vec<&DrawItem> = items
            .iter()
            .filter(|it| it.kind == ITEM_TEXT_SEGMENT)
            .collect();
        assert_eq!(text_segs.len(), segs.len());
        assert_eq!(text_segs[0].rect[0], expected_text_x0);

        let opt_items: Vec<&DrawItem> = items
            .iter()
            .filter(|it| it.kind == ITEM_OPTION_SEGMENT)
            .collect();
        assert_eq!(opt_items.len(), 3);
        // Independent literal expectation for scale-1 hit slack (2.0 px * scale).
        let expected_hit_slack = 2.0 * scale;
        for (i, opt) in opt_items.iter().enumerate() {
            assert_eq!(opt.index, i as i64);
            assert_ne!(opt.flags & ITEM_FLAG_CLICKABLE, 0);
            assert!(
                rect_inside(opt.rect, cbox.rect),
                "option {i} rect {:?} must lie inside box {:?}",
                opt.rect,
                cbox.rect
            );
            assert_eq!(opt.rect[1], expected_prompt_y - expected_hit_slack);
            assert_eq!(opt.rect[3], expected_prompt_y + opt_band_h);

            // Center click hits this option.
            let cx = (opt.rect[0] + opt.rect[2]) * 0.5;
            let cy = (opt.rect[1] + opt.rect[3]) * 0.5;
            let h = hit_ok(r.handle, r.revision, cx, cy);
            assert_eq!(h.kind, HIT_OPTION);
            assert_eq!(h.index, i as i64);

            // Below-baseline click within hit slack (1.0 * scale below prompt_y) still hits.
            let below_y = expected_prompt_y - 1.0 * scale;
            let h_below = hit_ok(r.handle, r.revision, cx, below_y);
            assert_eq!(h_below.kind, HIT_OPTION);
            assert_eq!(h_below.index, i as i64);

            // Click further below hit slack misses this option.
            let miss_y = expected_prompt_y - expected_hit_slack - 0.5;
            let h_miss = hit_ok(r.handle, r.revision, cx, miss_y);
            assert_ne!(h_miss.kind, HIT_OPTION);
        }
        assert_ne!(opt_items[1].flags & ITEM_FLAG_ACTIVE_MODE, 0);
        assert_ne!(opt_items[2].flags & ITEM_FLAG_HIGHLIGHTED, 0);

        // Exactly one mode underline, sitting directly under option 1 ("2Point").
        let underlines: Vec<&DrawItem> = items
            .iter()
            .filter(|it| it.kind == ITEM_MODE_UNDERLINE)
            .collect();
        assert_eq!(underlines.len(), 1);
        let u = underlines[0];
        assert_eq!(u.index, 1);
        assert_eq!(u.rect[0], opt_items[1].rect[0]);
        assert_eq!(u.rect[2], opt_items[1].rect[2]);
        assert!(u.rect[1] < u.rect[3] && u.rect[3] < expected_prompt_y);
        assert!(rect_inside(u.rect, cbox.rect));

        // Input text origin follows all segments plus trailing space.
        let total_seg_w: f64 = segs.iter().map(|s| s.width).sum();
        let expected_input_x = expected_text_x0 + total_seg_w + trailing_space;
        let input_item = items
            .iter()
            .find(|it| it.kind == ITEM_INPUT_TEXT)
            .expect("input text item");
        assert_eq!(input_item.rect[0], expected_input_x);
        assert_eq!(input_item.rect[1], expected_prompt_y);
        assert!(rect_inside(input_item.rect, cbox.rect));

        // Selection and caret are offset from input text origin and lie inside box.
        let sel = items
            .iter()
            .find(|it| it.kind == ITEM_SELECTION_RECT)
            .expect("selection rect item");
        assert_eq!(
            sel.rect,
            [
                expected_input_x + req.selection_x0,
                expected_prompt_y - CONSOLE_CARET_BELOW * scale,
                expected_input_x + req.selection_x1,
                expected_prompt_y + input_font,
            ]
        );
        assert!(rect_inside(sel.rect, cbox.rect));

        let caret = items
            .iter()
            .find(|it| it.kind == ITEM_CARET_RECT)
            .expect("caret rect item");
        // Historical host endpoints: left has a literal pixel inset; right is scaled.
        // Keep these independent of production constants to catch a width/end confusion.
        let expected_caret_x0 = expected_input_x + req.caret_x + 1.0;
        let expected_caret_x1 = expected_input_x + req.caret_x + 1.5 * scale;
        assert_eq!(
            caret.rect,
            [
                expected_caret_x0,
                expected_prompt_y - CONSOLE_CARET_BELOW * scale,
                expected_caret_x1,
                expected_prompt_y + CONSOLE_CARET_ABOVE * scale,
            ]
        );
        assert!(rect_inside(caret.rect, cbox.rect));

        // Inactive console omits focus line and caret.
        req.op = OP_PUBLISH;
        req.flags = REQ_CONSOLE_LAYOUT;
        let r2 = apply_ok(r.handle, &req, &segs, &[]);
        let items2 = read_all(r.handle, r2.revision);
        assert!(items2.iter().all(|it| it.kind != ITEM_FOCUS_LINE));
        assert!(items2.iter().all(|it| it.kind != ITEM_CARET_RECT));
        assert!(items2.iter().all(|it| it.kind != ITEM_SELECTION_RECT));

        destroy_ok(r.handle);
    }
}

#[test]
fn console_layout_refuses_invalid_flags_and_omits_box_below_minimum_height() {
    let mut base = CmdbarRequest {
        op: OP_CREATE,
        flags: REQ_CONSOLE_LAYOUT,
        width: 600.0,
        height: 140.0,
        scale: 1.0,
        line_h: 16.0,
        pad_x: 5.0,
        pad_y: 14.0,
        top_inset: 78.0,
        history_count: 1,
        scroll_offset: 0,
        max_completions: 0,
        prompt_x_offset: 0.0,
        input_x: 0.0,
        selection_x0: 0.0,
        selection_x1: 0.0,
        caret_x: 0.0,
    };

    // Invalid flag combinations with REQ_CONSOLE_LAYOUT must be refused (status 1).
    let mut out = CmdbarReply::default();
    for bad_flags in [
        REQ_CONSOLE_LAYOUT | REQ_SCALE_METRICS,
        REQ_CONSOLE_LAYOUT | REQ_SHOW_COMPLETIONS,
        REQ_CONSOLE_LAYOUT | REQ_SCALE_METRICS | REQ_SHOW_COMPLETIONS,
    ] {
        let mut bad = base;
        bad.flags = bad_flags;
        let rc = unsafe {
            narwhal_ui_cmdbar_apply(
                0,
                &bad,
                size_of::<CmdbarRequest>(),
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                &mut out,
                size_of::<CmdbarReply>(),
            )
        };
        assert_eq!(rc, 1, "flags {bad_flags:#x} must be rejected");
    }

    // Passing completion_flags in console mode must be refused.
    let comp = [COMP_CLICKABLE];
    let rc_comp = unsafe {
        narwhal_ui_cmdbar_apply(
            0,
            &base,
            size_of::<CmdbarRequest>(),
            std::ptr::null(),
            0,
            comp.as_ptr(),
            comp.len(),
            &mut out,
            size_of::<CmdbarReply>(),
        )
    };
    assert_eq!(rc_comp, 1);

    // Zero input font size (pad_y) in console mode must be refused.
    let mut zero_font = base;
    zero_font.pad_y = 0.0;
    let rc_font = unsafe {
        narwhal_ui_cmdbar_apply(
            0,
            &zero_font,
            size_of::<CmdbarRequest>(),
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            &mut out,
            size_of::<CmdbarReply>(),
        )
    };
    assert_eq!(rc_font, 1);

    // Box shorter than or equal to CONSOLE_MIN_BOX_H * scale must NOT be emitted.
    for scale in [1.0f64, 2.0f64] {
        let margin = 5.0 * scale;
        let tab_row_h = 78.0 * scale;
        let min_h = CONSOLE_MIN_BOX_H * scale;

        // Exact boundary: console_h == min_h -> not emitted.
        base.op = OP_CREATE;
        base.scale = scale;
        base.pad_x = margin;
        base.pad_y = 14.0 * scale;
        base.line_h = 16.0 * scale;
        base.top_inset = tab_row_h;
        base.height = tab_row_h + 2.0 * margin + min_h;
        let r_short = apply_ok(0, &base, &[], &[]);
        let items_short = read_all(r_short.handle, r_short.revision);
        assert!(
            items_short.iter().all(|it| it.kind != ITEM_CONSOLE_BOX),
            "box at exact minimum height must not be emitted at scale {scale}"
        );
        assert_eq!(r_short.visible_history, 0);

        // Strictly taller than minimum -> emitted.
        base.op = OP_PUBLISH;
        base.height = tab_row_h + 2.0 * margin + min_h + 1.0;
        let r_ok = apply_ok(r_short.handle, &base, &[], &[]);
        let items_ok = read_all(r_short.handle, r_ok.revision);
        assert!(
            items_ok.iter().any(|it| it.kind == ITEM_CONSOLE_BOX),
            "box above minimum height must be emitted at scale {scale}"
        );

        destroy_ok(r_short.handle);
    }
}
