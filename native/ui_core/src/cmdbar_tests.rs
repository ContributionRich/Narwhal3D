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
