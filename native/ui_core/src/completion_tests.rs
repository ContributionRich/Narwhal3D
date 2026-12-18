//! Unit and FFI tests for bounded completion popup layout & immutable revisioned snapshots (#212).

use crate::completion::*;
use crate::completion_ffi::*;
use std::mem::{size_of, MaybeUninit};

fn base_req(op: u32, anchor_x: f64, anchor_y: f64) -> CompletionRequest {
    CompletionRequest {
        op,
        flags: 0,
        anchor_x,
        anchor_y,
        bounds_x: 0.0,
        bounds_y: 0.0,
        bounds_width: 800.0,
        bounds_height: 600.0,
        scale: 1.0,
        line_h: 16.0,
        pad_x: 12.0,
        pad_y: 3.0,
        min_width: 260.0,
        max_width: 0.0,
        max_rows: 12,
        scroll_offset: 0,
        highlighted_index: 0,
    }
}

fn entry(width: f64, clickable: bool) -> CompletionEntryInput {
    CompletionEntryInput {
        label_width: width,
        flags: if clickable { COMP_CLICKABLE } else { 0 },
        reserved: 0,
    }
}

fn apply_ok(
    handle: u64,
    req: &CompletionRequest,
    entries: &[CompletionEntryInput],
) -> CompletionReply {
    let mut reply = MaybeUninit::<CompletionReply>::uninit();
    let rc = unsafe {
        narwhal_ui_completion_apply(
            handle,
            req,
            size_of::<CompletionRequest>(),
            if entries.is_empty() {
                std::ptr::null()
            } else {
                entries.as_ptr()
            },
            entries.len(),
            reply.as_mut_ptr(),
            size_of::<CompletionReply>(),
        )
    };
    assert_eq!(rc, 0, "apply failed with rc={rc}");
    unsafe { reply.assume_init() }
}

fn read_all(handle: u64, revision: u64) -> Vec<CompletionDrawItem> {
    let mut total = MaybeUninit::<usize>::uninit();
    assert_eq!(
        unsafe {
            narwhal_ui_completion_read(
                handle,
                revision,
                0,
                std::ptr::null_mut(),
                0,
                total.as_mut_ptr(),
            )
        },
        0
    );
    let count = unsafe { total.assume_init() };
    let mut items = vec![MaybeUninit::<CompletionDrawItem>::uninit(); count];
    let mut total2 = MaybeUninit::<usize>::uninit();
    assert_eq!(
        unsafe {
            narwhal_ui_completion_read(
                handle,
                revision,
                0,
                items.as_mut_ptr().cast(),
                count,
                total2.as_mut_ptr(),
            )
        },
        0
    );
    assert_eq!(count, unsafe { total2.assume_init() });
    items
        .into_iter()
        .map(|it| unsafe { it.assume_init() })
        .collect()
}

fn hit_ok(handle: u64, revision: u64, x: f64, y: f64) -> CompletionHitResult {
    let mut out = MaybeUninit::<CompletionHitResult>::uninit();
    assert_eq!(
        unsafe {
            narwhal_ui_completion_hit(
                handle,
                revision,
                x,
                y,
                out.as_mut_ptr(),
                size_of::<CompletionHitResult>(),
            )
        },
        0
    );
    unsafe { out.assume_init() }
}

fn destroy_ok(handle: u64) {
    let req = CompletionRequest {
        op: OP_DESTROY,
        ..Default::default()
    };
    let mut reply = MaybeUninit::<CompletionReply>::uninit();
    assert_eq!(
        unsafe {
            narwhal_ui_completion_apply(
                handle,
                &req,
                size_of::<CompletionRequest>(),
                std::ptr::null(),
                0,
                reply.as_mut_ptr(),
                size_of::<CompletionReply>(),
            )
        },
        0
    );
}

#[test]
fn abi_version_and_struct_sizes() {
    assert_eq!(narwhal_ui_completion_abi(), 1);
    assert_eq!(size_of::<CompletionEntryInput>(), 16);
    assert_eq!(size_of::<CompletionRequest>(), 128);
    assert_eq!(size_of::<CompletionReply>(), 168);
    assert_eq!(size_of::<CompletionDrawItem>(), 80);
    assert_eq!(size_of::<CompletionHitResult>(), 56);
}

#[test]
fn maybe_uninit_err_short_and_ok_read_roundtrip() {
    let req = base_req(OP_CREATE, 0.0, 500.0);
    let entries = [entry(42.0, true), entry(0.0, false), entry(21.0, true)];
    let reply = apply_ok(0, &req, &entries);
    // 1 clip frame + 1 backdrop + 3 rows = 5 items
    assert_eq!(reply.item_count, 5);

    // Out-of-bounds / oversized capacity (status 3) writes *total without writing buf.
    let mut total_short = MaybeUninit::<usize>::uninit();
    let mut short_buf = [MaybeUninit::<CompletionDrawItem>::uninit(); 6];
    let rc_short = unsafe {
        narwhal_ui_completion_read(
            reply.handle,
            reply.revision,
            0,
            short_buf.as_mut_ptr().cast(),
            short_buf.len(),
            total_short.as_mut_ptr(),
        )
    };
    assert_eq!(rc_short, 3);
    assert_eq!(unsafe { total_short.assume_init() }, 5);

    // Paged read (start=0, capacity=2) initializes only the requested prefix.
    let mut total_page = MaybeUninit::<usize>::uninit();
    let mut page_buf = [MaybeUninit::<CompletionDrawItem>::uninit(); 2];
    let rc_page = unsafe {
        narwhal_ui_completion_read(
            reply.handle,
            reply.revision,
            0,
            page_buf.as_mut_ptr().cast(),
            page_buf.len(),
            total_page.as_mut_ptr(),
        )
    };
    assert_eq!(rc_page, 0);
    assert_eq!(unsafe { total_page.assume_init() }, 5);
    assert_eq!(unsafe { page_buf[0].assume_init() }.kind, ITEM_CLIP_FRAME);
    assert_eq!(unsafe { page_buf[1].assume_init() }.kind, ITEM_BACKDROP);

    // OK (status 0) when capacity == total using MaybeUninit output buffer.
    let mut total_ok = MaybeUninit::<usize>::uninit();
    let mut ok_buf = [MaybeUninit::<CompletionDrawItem>::uninit(); 5];
    let rc_ok = unsafe {
        narwhal_ui_completion_read(
            reply.handle,
            reply.revision,
            0,
            ok_buf.as_mut_ptr().cast(),
            ok_buf.len(),
            total_ok.as_mut_ptr(),
        )
    };
    assert_eq!(rc_ok, 0);
    assert_eq!(unsafe { total_ok.assume_init() }, 5);
    let first = unsafe { ok_buf[0].assume_init() };
    assert_eq!(first.kind, ITEM_CLIP_FRAME);

    destroy_ok(reply.handle);
}

#[test]
fn resize_dpi_scaling_and_explicit_host_width_measurement() {
    let mut req = base_req(OP_CREATE, 10.0, 400.0);
    req.flags = REQ_SCALE_METRICS | REQ_AUTO_WIDTH;
    req.bounds_height = 400.0;
    req.min_width = 260.0;
    req.max_width = 400.0;
    // Longest label is 300px + 2 * 12px pad = 324px (> 260, <= 400)
    let entries = [entry(42.0, true), entry(300.0, true), entry(50.0, true)];
    let r1 = apply_ok(0, &req, &entries);
    assert_eq!(r1.revision, 1);
    assert_eq!(r1.effective_scale, 1.0);
    assert_eq!(r1.effective_line_h, 16.0);
    assert_eq!(r1.effective_width, 324.0);
    assert_eq!(r1.visible_rows, 3);
    assert_eq!(r1.popup_rect, [10.0, 352.0, 334.0, 400.0]);

    // Scale 1.5 with same pre-scaled host widths: min_width=390, pad_x=18, max_width=600,
    // line_h=24 -> content_w = 300 + 36 = 336 < 390 -> eff_width = 390.
    // Shrink bounds_height to 50 -> only floor(50 / 24) = 2 rows fit!
    req.op = OP_PUBLISH;
    req.scale = 1.5;
    req.bounds_height = 50.0;
    req.anchor_y = 50.0;
    let r2 = apply_ok(r1.handle, &req, &entries);
    assert_eq!(r2.revision, 2);
    assert_eq!(r2.effective_scale, 1.5);
    assert_eq!(r2.effective_line_h, 24.0);
    assert_eq!(r2.effective_pad_x, 18.0);
    assert_eq!(r2.effective_width, 390.0);
    assert_eq!(r2.max_rows_fit, 2);
    assert_eq!(r2.visible_rows, 2);
    assert_eq!(r2.max_scroll, 1);
    assert_eq!(r2.popup_rect, [10.0, 2.0, 400.0, 50.0]);

    destroy_ok(r1.handle);
}

#[test]
fn clipping_scroll_trailing_divider_and_draw_hit_identity() {
    // Narrow bounds [0, 0, 200, 100], anchor at (80, 100), min_width=260 -> clipped at x=200!
    let mut req = base_req(OP_CREATE, 80.0, 100.0);
    req.bounds_width = 200.0;
    req.bounds_height = 100.0;
    req.flags = REQ_CLAMP_HIGHLIGHT;
    req.max_rows = 4;
    req.highlighted_index = 1; // points at divider; should nudge forward to index 2!
    let entries = [
        entry(42.0, true), // 0
        entry(0.0, false), // 1: divider
        entry(49.0, true), // 2
        entry(0.0, false), // 3: trailing divider when slice is [0..4]!
        entry(63.0, true), // 4
        entry(70.0, true), // 5
    ];

    let r1 = apply_ok(0, &req, &entries);
    assert_eq!(r1.max_rows_fit, 4);
    assert_eq!(r1.max_scroll, 2);
    // Slice [0..4] ends with divider at index 3 -> trimmed to 3 visible rows!
    assert_eq!(r1.visible_rows, 3);
    assert_eq!(r1.highlighted_index, 2);
    assert_eq!(r1.popup_rect, [80.0, 52.0, 200.0, 100.0]);

    let items = read_all(r1.handle, r1.revision);
    let backdrop = items.iter().find(|it| it.kind == ITEM_BACKDROP).unwrap();
    assert_eq!(backdrop.rect, [80.0, 52.0, 200.0, 100.0]);
    assert_eq!(backdrop.unclipped_rect, [80.0, 52.0, 340.0, 100.0]);
    assert_ne!(backdrop.flags & ITEM_FLAG_CLIPPED, 0);

    let rows: Vec<&CompletionDrawItem> = items.iter().filter(|it| it.kind == ITEM_ROW).collect();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].rect, [80.0, 84.0, 200.0, 100.0]);
    assert_eq!(rows[1].rect, [80.0, 68.0, 200.0, 84.0]);
    assert_eq!(rows[2].rect, [80.0, 52.0, 200.0, 68.0]);
    assert_ne!(rows[2].flags & ITEM_FLAG_HIGHLIGHTED, 0);

    // Draw/hit identity: every visible row hits identically to its drawn rect.
    for (idx, item) in items.iter().enumerate() {
        if item.kind != ITEM_ROW {
            continue;
        }
        let cx = (item.rect[0] + item.rect[2]) * 0.5;
        let cy = (item.rect[1] + item.rect[3]) * 0.5;
        let hit = hit_ok(r1.handle, r1.revision, cx, cy);
        if item.flags & ITEM_FLAG_CLICKABLE != 0 {
            assert_eq!(hit.kind, HIT_ROW);
            assert_eq!(hit.index, item.index);
        } else {
            assert_eq!(hit.kind, HIT_DIVIDER);
            assert_eq!(hit.index, item.index);
        }
        assert_eq!(hit.item_index, idx as u64);
        assert_eq!(hit.rect, item.rect);
    }

    // Half-open pointer boundary checks on clipped right edge x=200.0 and top edge y=100.0:
    assert_eq!(hit_ok(r1.handle, r1.revision, 80.0, 99.999).kind, HIT_ROW);
    assert_eq!(hit_ok(r1.handle, r1.revision, 199.999, 90.0).index, 0);
    // Right edge x=200.0 (inside unclipped [80, 340) but clipped away) -> HIT_OUTSIDE!
    assert_eq!(
        hit_ok(r1.handle, r1.revision, 200.0, 90.0).kind,
        HIT_OUTSIDE
    );
    assert_eq!(
        hit_ok(r1.handle, r1.revision, 250.0, 90.0).kind,
        HIT_OUTSIDE
    );
    // Exact boundary y=84.0 belongs to row 0 [84, 100), not row 1 (divider) [68, 84)
    let b84 = hit_ok(r1.handle, r1.revision, 100.0, 84.0);
    assert_eq!(b84.kind, HIT_ROW);
    assert_eq!(b84.index, 0);
    // Inside divider [68, 84) -> HIT_DIVIDER
    assert_eq!(
        hit_ok(r1.handle, r1.revision, 100.0, 75.0).kind,
        HIT_DIVIDER
    );
    // Exact bottom edge y=52.0 belongs to row 2, below y=51.999 is HIT_OUTSIDE
    assert_eq!(hit_ok(r1.handle, r1.revision, 100.0, 52.0).index, 2);
    assert_eq!(
        hit_ok(r1.handle, r1.revision, 100.0, 51.999).kind,
        HIT_OUTSIDE
    );

    // Scroll to end (over-scrolled -> clamps to max_scroll = 2 -> indices 2..6)
    req.op = OP_PUBLISH;
    req.scroll_offset = 999;
    req.flags |= REQ_CLAMP_X;
    let r2 = apply_ok(r1.handle, &req, &entries);
    assert_eq!(r2.scroll_offset, 2);
    assert_eq!(r2.visible_rows, 4);
    // Clamped horizontally to x=0 because width=260 > bounds_width=200 -> [0, 200)
    assert_eq!(r2.popup_rect, [0.0, 36.0, 200.0, 100.0]);
    let items2 = read_all(r2.handle, r2.revision);
    let idxs2: Vec<i64> = items2
        .iter()
        .filter(|it| it.kind == ITEM_ROW)
        .map(|it| it.index)
        .collect();
    assert_eq!(idxs2, vec![2, 3, 4, 5]);

    destroy_ok(r1.handle);
}

#[test]
fn stale_snapshot_and_closed_handle_rejected_for_read_and_hit() {
    let mut req = base_req(OP_CREATE, 0.0, 400.0);
    let entries = [entry(42.0, true), entry(49.0, true)];
    let r1 = apply_ok(0, &req, &entries);
    assert_eq!(r1.revision, 1);

    req.op = OP_PUBLISH;
    req.bounds_width = 500.0;
    let r2 = apply_ok(r1.handle, &req, &entries);
    assert_eq!(r2.revision, 2);

    // Stale revision 1 rejected on read and hit
    let mut total = 77usize;
    assert_eq!(
        unsafe {
            narwhal_ui_completion_read(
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
    assert_eq!(total, 77, "stale read must not write output");

    let mut hit = CompletionHitResult::default();
    assert_eq!(
        unsafe {
            narwhal_ui_completion_hit(
                r1.handle,
                r1.revision,
                10.0,
                390.0,
                &mut hit,
                size_of::<CompletionHitResult>(),
            )
        },
        2
    );

    // Future revision rejected
    assert_eq!(
        unsafe {
            narwhal_ui_completion_hit(
                r1.handle,
                99,
                10.0,
                390.0,
                &mut hit,
                size_of::<CompletionHitResult>(),
            )
        },
        2
    );

    // Current revision 2 succeeds
    assert_eq!(
        unsafe {
            narwhal_ui_completion_hit(
                r1.handle,
                r2.revision,
                10.0,
                390.0,
                &mut hit,
                size_of::<CompletionHitResult>(),
            )
        },
        0
    );
    assert_eq!(hit.kind, HIT_ROW);
    assert_eq!(hit.index, 0);

    // Destroy handle -> subsequent read/hit/destroy rejected with 2
    destroy_ok(r1.handle);
    assert_eq!(
        unsafe {
            narwhal_ui_completion_read(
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
            narwhal_ui_completion_hit(
                r1.handle,
                r2.revision,
                10.0,
                390.0,
                &mut hit,
                size_of::<CompletionHitResult>(),
            )
        },
        2
    );
    let dreq = CompletionRequest {
        op: OP_DESTROY,
        ..Default::default()
    };
    let mut dreply = CompletionReply::default();
    assert_eq!(
        unsafe {
            narwhal_ui_completion_apply(
                r1.handle,
                &dreq,
                size_of::<CompletionRequest>(),
                std::ptr::null(),
                0,
                &mut dreply,
                size_of::<CompletionReply>(),
            )
        },
        2
    );
}

#[test]
fn invalid_arguments_and_overlapping_buffers_rejected_without_mutation() {
    let req = base_req(OP_CREATE, 0.0, 400.0);
    let entries = [entry(42.0, true)];
    let r1 = apply_ok(0, &req, &entries);
    let mut out = CompletionReply::default();

    let mut bad_req = base_req(99, 0.0, 400.0);
    assert_eq!(
        unsafe {
            narwhal_ui_completion_apply(
                r1.handle,
                &bad_req,
                size_of::<CompletionRequest>(),
                std::ptr::null(),
                0,
                &mut out,
                size_of::<CompletionReply>(),
            )
        },
        1
    );

    bad_req = base_req(OP_PUBLISH, 0.0, 400.0);
    bad_req.scale = 0.0;
    assert_eq!(
        unsafe {
            narwhal_ui_completion_apply(
                r1.handle,
                &bad_req,
                size_of::<CompletionRequest>(),
                std::ptr::null(),
                0,
                &mut out,
                size_of::<CompletionReply>(),
            )
        },
        1
    );

    bad_req = base_req(OP_PUBLISH, f64::NAN, 400.0);
    assert_eq!(
        unsafe {
            narwhal_ui_completion_apply(
                r1.handle,
                &bad_req,
                size_of::<CompletionRequest>(),
                std::ptr::null(),
                0,
                &mut out,
                size_of::<CompletionReply>(),
            )
        },
        1
    );

    bad_req = base_req(OP_PUBLISH, 0.0, 400.0);
    bad_req.min_width = 300.0;
    bad_req.max_width = 200.0;
    assert_eq!(
        unsafe {
            narwhal_ui_completion_apply(
                r1.handle,
                &bad_req,
                size_of::<CompletionRequest>(),
                std::ptr::null(),
                0,
                &mut out,
                size_of::<CompletionReply>(),
            )
        },
        1
    );

    let bad_entry = CompletionEntryInput {
        label_width: -1.0,
        flags: COMP_CLICKABLE,
        reserved: 0,
    };
    let good_req = base_req(OP_PUBLISH, 0.0, 400.0);
    assert_eq!(
        unsafe {
            narwhal_ui_completion_apply(
                r1.handle,
                &good_req,
                size_of::<CompletionRequest>(),
                &bad_entry,
                1,
                &mut out,
                size_of::<CompletionReply>(),
            )
        },
        1
    );

    // Overlapping input & output rejected before reading/writing
    #[repr(C)]
    union AliasBuf {
        req: CompletionRequest,
        rep: CompletionReply,
    }
    let mut alias = AliasBuf { req: good_req };
    assert_eq!(
        unsafe {
            narwhal_ui_completion_apply(
                r1.handle,
                &raw const alias.req,
                size_of::<CompletionRequest>(),
                std::ptr::null(),
                0,
                &raw mut alias.rep,
                size_of::<CompletionReply>(),
            )
        },
        1
    );

    // Overlapping entries & output rejected before reading/writing
    #[repr(C)]
    union EntryAlias {
        entries: [CompletionEntryInput; 1],
        rep: CompletionReply,
    }
    let mut e_alias = EntryAlias {
        entries: [entry(42.0, true)],
    };
    assert_eq!(
        unsafe {
            narwhal_ui_completion_apply(
                r1.handle,
                &good_req,
                size_of::<CompletionRequest>(),
                (&raw const e_alias.entries).cast(),
                1,
                &raw mut e_alias.rep,
                size_of::<CompletionReply>(),
            )
        },
        1
    );

    // Overlapping total & output in read rejected
    #[repr(C)]
    union ReadAlias {
        items: [CompletionDrawItem; 2],
        total: usize,
    }
    let mut r_alias = ReadAlias { total: 0 };
    assert_eq!(
        unsafe {
            narwhal_ui_completion_read(
                r1.handle,
                r1.revision,
                0,
                (&raw mut r_alias.items).cast(),
                1,
                &raw mut r_alias.total,
            )
        },
        1
    );

    // Original revision 1 must remain completely intact
    assert_eq!(hit_ok(r1.handle, r1.revision, 10.0, 390.0).kind, HIT_ROW);
    destroy_ok(r1.handle);
}

#[test]
fn highlight_resolves_against_surviving_clipped_rows_and_sub_unit_max_width_cap() {
    // Anchor y=80 above clip_rect y=[0, 64) clips away row 0 ("A"); row 1 ("B") survives.
    let mut req = base_req(OP_CREATE, 0.0, 80.0);
    req.bounds_y = 0.0;
    req.bounds_height = 64.0;
    req.flags = REQ_CLAMP_HIGHLIGHT;
    req.highlighted_index = 0;
    let entries = [entry(30.0, true), entry(30.0, true)];
    let r1 = apply_ok(0, &req, &entries);
    assert_eq!(r1.visible_rows, 1);
    assert_eq!(r1.highlighted_index, 1);
    let items = read_all(r1.handle, r1.revision);
    let row = items.iter().find(|it| it.kind == ITEM_ROW).unwrap();
    assert_eq!(row.index, 1);
    assert_ne!(row.flags & ITEM_FLAG_HIGHLIGHTED, 0);

    // Without REQ_CLAMP_HIGHLIGHT, clipped-out row 0 clears highlight to -1.
    req.op = OP_PUBLISH;
    req.flags = 0;
    req.highlighted_index = 0;
    let r2 = apply_ok(r1.handle, &req, &entries);
    assert_eq!(r2.visible_rows, 1);
    assert_eq!(r2.highlighted_index, -1);

    // Positive max_width=0.4 that rounds to 0 under REQ_SCALE_METRICS must still cap width to 0,
    // not fall back to unlimited auto-width.
    req.flags = REQ_SCALE_METRICS | REQ_AUTO_WIDTH;
    req.anchor_y = 64.0;
    req.min_width = 0.0;
    req.max_width = 0.4;
    req.scale = 1.0;
    let r3 = apply_ok(r1.handle, &req, &[entry(100.0, true)]);
    assert_eq!(r3.effective_width, 0.0);
    assert_eq!(r3.visible_rows, 0);

    destroy_ok(r1.handle);
}

#[test]
fn step_export_is_revision_checked_and_fail_closed() {
    let mut req = base_req(OP_CREATE, 0.0, 400.0);
    req.bounds_width = 260.0;
    req.bounds_height = 400.0;
    let ents = [entry(10.0, true), entry(0.0, false), entry(10.0, true)];
    let (handle, revision) = {
        let r = apply_ok(0, &req, &ents);
        (r.handle, r.revision)
    };
    let mut out = 0i64;
    assert_eq!(
        unsafe { narwhal_ui_completion_step(handle, revision, 0, 1, &mut out) },
        0
    );
    assert_eq!(out, 2);
    assert_eq!(
        unsafe { narwhal_ui_completion_step(handle, revision + 1, 0, 1, &mut out) },
        2
    );
    assert_eq!(
        unsafe { narwhal_ui_completion_step(handle, revision, 0, 1, std::ptr::null_mut()) },
        1
    );
    destroy_ok(handle);
    assert_eq!(
        unsafe { narwhal_ui_completion_step(handle, revision, 0, 1, &mut out) },
        2
    );
}
