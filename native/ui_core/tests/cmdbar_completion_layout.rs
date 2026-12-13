//! Native C ABI tests for command-bar and completion popup layout migrated from
//! `spike/test_ui_cmdbar_layout.py` and `spike/test_ui_completion_layout.py` (#334).
//!
//! GPL-3.0-or-later.
//!
//! Exercises the exported C ABI (`narwhal_ui_cmdbar_*` and `narwhal_ui_completion_*`)
//! against independent closed-form expected geometry.

use narwhal_ui_core::narwhal_editor_abi;
use std::mem::size_of;

const LINE_H: f64 = 16.0;
const PAD_X: f64 = 8.0;
const PAD_Y: f64 = 4.0;
const MAX_COMPLETIONS: u64 = 5;

const CMD_REQ_SCALE_METRICS: u32 = 1 << 0;
const CMD_REQ_SHOW_COMPLETIONS: u32 = 1 << 1;
const CMD_SEG_ACTIVE_MODE: u32 = 1 << 0;
const CMD_SEG_HOVERED: u32 = 1 << 1;
const CMD_COMP_CLICKABLE: u32 = 1 << 0;
const CMD_COMP_HIGHLIGHTED: u32 = 1 << 1;
const CMD_ITEM_HISTORY_ROW: u32 = 2;
const CMD_ITEM_OPTION_SEGMENT: u32 = 4;
const CMD_ITEM_COMPLETION_ROW: u32 = 5;
const CMD_ITEM_FLAG_CLIPPED: u32 = 1 << 1;
const CMD_HIT_OUTSIDE: u32 = 0;
const CMD_HIT_BACKGROUND: u32 = 1;
const CMD_HIT_OPTION: u32 = 4;
const CMD_HIT_COMPLETION: u32 = 5;

const COMP_REQ_SCALE_METRICS: u32 = 1 << 0;
const COMP_REQ_AUTO_WIDTH: u32 = 1 << 1;
const COMP_REQ_CLAMP_X: u32 = 1 << 2;
const COMP_REQ_CLAMP_HIGHLIGHT: u32 = 1 << 3;
const COMP_ENTRY_CLICKABLE: u32 = 1 << 0;
const COMP_ITEM_ROW: u32 = 2;
const COMP_ITEM_FLAG_CLICKABLE: u32 = 1 << 0;
const COMP_ITEM_FLAG_CLIPPED: u32 = 1 << 1;
const COMP_HIT_OUTSIDE: u32 = 0;
const COMP_HIT_DIVIDER: u32 = 2;
const COMP_HIT_ROW: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CmdbarRequest {
    op: u32,
    flags: u32,
    width: f64,
    height: f64,
    scale: f64,
    line_h: f64,
    pad_x: f64,
    pad_y: f64,
    top_inset: f64,
    history_count: u64,
    scroll_offset: u64,
    max_completions: u64,
    prompt_x_offset: f64,
    input_x: f64,
    selection_x0: f64,
    selection_x1: f64,
    caret_x: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CmdbarSegment {
    width: f64,
    option_index: i64,
    flags: u32,
    reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CmdbarReply {
    handle: u64,
    revision: u64,
    item_count: u64,
    max_history: u64,
    visible_history: u64,
    scroll_offset: u64,
    max_scroll: u64,
    visible_completions: u64,
    prompt_y: f64,
    clip_rect: [f64; 4],
    effective_line_h: f64,
    effective_scale: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CmdbarItem {
    kind: u32,
    flags: u32,
    index: i64,
    rect: [f64; 4],
    unclipped_rect: [f64; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CmdbarHit {
    kind: u32,
    flags: u32,
    index: i64,
    item_index: u64,
    rect: [f64; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CompletionEntryInput {
    label_width: f64,
    flags: u32,
    reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CompletionRequest {
    op: u32,
    flags: u32,
    anchor_x: f64,
    anchor_y: f64,
    bounds_x: f64,
    bounds_y: f64,
    bounds_width: f64,
    bounds_height: f64,
    scale: f64,
    line_h: f64,
    pad_x: f64,
    pad_y: f64,
    min_width: f64,
    max_width: f64,
    max_rows: u64,
    scroll_offset: u64,
    highlighted_index: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CompletionReply {
    handle: u64,
    revision: u64,
    item_count: u64,
    max_rows_fit: u64,
    visible_rows: u64,
    scroll_offset: u64,
    max_scroll: u64,
    highlighted_index: i64,
    popup_rect: [f64; 4],
    clip_rect: [f64; 4],
    effective_width: f64,
    effective_line_h: f64,
    effective_scale: f64,
    effective_pad_x: f64,
    effective_pad_y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CompletionItem {
    kind: u32,
    flags: u32,
    index: i64,
    rect: [f64; 4],
    unclipped_rect: [f64; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CompletionHit {
    kind: u32,
    flags: u32,
    index: i64,
    item_index: u64,
    rect: [f64; 4],
}

unsafe extern "C" {
    fn narwhal_ui_cmdbar_abi() -> u32;
    fn narwhal_ui_cmdbar_apply(
        handle: u64,
        request: *const CmdbarRequest,
        request_bytes: usize,
        segments: *const CmdbarSegment,
        segment_count: usize,
        completion_flags: *const u32,
        completion_count: usize,
        output: *mut CmdbarReply,
        output_bytes: usize,
    ) -> u32;
    fn narwhal_ui_cmdbar_read(
        handle: u64,
        revision: u64,
        start: usize,
        output: *mut CmdbarItem,
        capacity: usize,
        total: *mut usize,
    ) -> u32;
    fn narwhal_ui_cmdbar_hit(
        handle: u64,
        revision: u64,
        x: f64,
        y: f64,
        output: *mut CmdbarHit,
        output_bytes: usize,
    ) -> u32;

    fn narwhal_ui_completion_abi() -> u32;
    fn narwhal_ui_completion_apply(
        handle: u64,
        request: *const CompletionRequest,
        request_bytes: usize,
        entries: *const CompletionEntryInput,
        entry_count: usize,
        output: *mut CompletionReply,
        output_bytes: usize,
    ) -> u32;
    fn narwhal_ui_completion_read(
        handle: u64,
        revision: u64,
        start: usize,
        output: *mut CompletionItem,
        capacity: usize,
        total: *mut usize,
    ) -> u32;
    fn narwhal_ui_completion_hit(
        handle: u64,
        revision: u64,
        x: f64,
        y: f64,
        output: *mut CompletionHit,
        output_bytes: usize,
    ) -> u32;
}

fn cmdbar_publish(
    handle: &mut u64,
    mut req: CmdbarRequest,
    segments: &[CmdbarSegment],
    comp_flags: &[u32],
) -> CmdbarReply {
    req.op = if *handle == 0 { 0 } else { 1 };
    let mut reply = CmdbarReply::default();
    let rc = unsafe {
        narwhal_ui_cmdbar_apply(
            *handle,
            &req,
            size_of::<CmdbarRequest>(),
            if segments.is_empty() {
                std::ptr::null()
            } else {
                segments.as_ptr()
            },
            segments.len(),
            if comp_flags.is_empty() {
                std::ptr::null()
            } else {
                comp_flags.as_ptr()
            },
            comp_flags.len(),
            &mut reply,
            size_of::<CmdbarReply>(),
        )
    };
    assert_eq!(rc, 0, "cmdbar apply failed: rc={rc}");
    *handle = reply.handle;
    reply
}

fn cmdbar_read_items(handle: u64, revision: u64, count: u64) -> Vec<CmdbarItem> {
    let mut items = vec![CmdbarItem::default(); count as usize];
    let mut total = 0usize;
    let rc = unsafe {
        narwhal_ui_cmdbar_read(
            handle,
            revision,
            0,
            items.as_mut_ptr(),
            items.len(),
            &mut total,
        )
    };
    assert_eq!(rc, 0);
    assert_eq!(total, items.len());
    items
}

fn cmdbar_hit(handle: u64, revision: u64, x: f64, y: f64) -> (u32, CmdbarHit) {
    let mut hit = CmdbarHit::default();
    let rc =
        unsafe { narwhal_ui_cmdbar_hit(handle, revision, x, y, &mut hit, size_of::<CmdbarHit>()) };
    (rc, hit)
}

fn cmdbar_destroy(handle: u64) {
    if handle != 0 {
        let req = CmdbarRequest {
            op: 2,
            ..Default::default()
        };
        let mut reply = CmdbarReply::default();
        let rc = unsafe {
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
        };
        assert_eq!(rc, 0);
    }
}

fn completion_publish(
    handle: &mut u64,
    mut req: CompletionRequest,
    entries: &[CompletionEntryInput],
) -> CompletionReply {
    req.op = if *handle == 0 { 0 } else { 1 };
    let mut reply = CompletionReply::default();
    let rc = unsafe {
        narwhal_ui_completion_apply(
            *handle,
            &req,
            size_of::<CompletionRequest>(),
            if entries.is_empty() {
                std::ptr::null()
            } else {
                entries.as_ptr()
            },
            entries.len(),
            &mut reply,
            size_of::<CompletionReply>(),
        )
    };
    assert_eq!(rc, 0, "completion apply failed: rc={rc}");
    *handle = reply.handle;
    reply
}

fn completion_read_items(handle: u64, revision: u64, count: u64) -> Vec<CompletionItem> {
    let mut items = vec![CompletionItem::default(); count as usize];
    let mut total = 0usize;
    let rc = unsafe {
        narwhal_ui_completion_read(
            handle,
            revision,
            0,
            items.as_mut_ptr(),
            items.len(),
            &mut total,
        )
    };
    assert_eq!(rc, 0);
    assert_eq!(total, items.len());
    items
}

fn completion_hit(handle: u64, revision: u64, x: f64, y: f64) -> (u32, CompletionHit) {
    let mut hit = CompletionHit::default();
    let rc = unsafe {
        narwhal_ui_completion_hit(handle, revision, x, y, &mut hit, size_of::<CompletionHit>())
    };
    (rc, hit)
}

fn completion_destroy(handle: u64) {
    if handle != 0 {
        let req = CompletionRequest {
            op: 2,
            ..Default::default()
        };
        let mut reply = CompletionReply::default();
        let rc = unsafe {
            narwhal_ui_completion_apply(
                handle,
                &req,
                size_of::<CompletionRequest>(),
                std::ptr::null(),
                0,
                &mut reply,
                size_of::<CompletionReply>(),
            )
        };
        assert_eq!(rc, 0);
    }
}

#[test]
fn cmdbar_layout_and_history_matrix() {
    assert_eq!(narwhal_editor_abi(), 1);
    assert_eq!(unsafe { narwhal_ui_cmdbar_abi() }, 1);
    let mut handle = 0u64;
    for height in [12i64, 24, 40, 60, 94, 160] {
        for n_hist in [0u64, 1, 3, 10, 25] {
            let usable = (height - 8).max(0);
            let expected_max_hist = ((usable / 16) - 1).max(0) as u64;
            let shown = n_hist.min(expected_max_hist);
            let expected_ys: Vec<f64> = (0..shown)
                .map(|i| PAD_Y + LINE_H * ((shown - i) as f64))
                .collect();

            let snap = cmdbar_publish(
                &mut handle,
                CmdbarRequest {
                    width: 800.0,
                    height: height as f64,
                    scale: 1.0,
                    line_h: LINE_H,
                    pad_x: PAD_X,
                    pad_y: PAD_Y,
                    history_count: n_hist,
                    max_completions: MAX_COMPLETIONS,
                    ..Default::default()
                },
                &[],
                &[],
            );
            assert_eq!(snap.prompt_y, PAD_Y);
            assert_eq!(snap.max_history, expected_max_hist);
            assert_eq!(snap.visible_history, shown);
            let items = cmdbar_read_items(handle, snap.revision, snap.item_count);
            let got_ys: Vec<f64> = items
                .iter()
                .filter(|it| it.kind == CMD_ITEM_HISTORY_ROW)
                .map(|it| it.rect[1])
                .collect();
            assert_eq!(got_ys, expected_ys);
        }
    }
    cmdbar_destroy(handle);
}

#[test]
fn cmdbar_option_boxes_and_half_open_hits() {
    let raw_segments: [(&str, Option<i64>, u32); 7] = [
        ("Radius ( ", None, 0),
        ("Deformable=No", Some(0), 0),
        ("  ", None, 0),
        ("2Point", Some(1), CMD_SEG_ACTIVE_MODE),
        ("  ", None, 0),
        ("3Point", Some(2), CMD_SEG_HOVERED),
        (" ):", None, 0),
    ];
    let mut segs = Vec::new();
    let mut expected_boxes = Vec::new();
    let mut x = PAD_X;
    for (text, opt_idx, flags) in raw_segments {
        let w = 7.0 * (text.len() as f64);
        segs.push(CmdbarSegment {
            width: w,
            option_index: opt_idx.unwrap_or(-1),
            flags,
            reserved: 0,
        });
        if let Some(idx) = opt_idx {
            expected_boxes.push((idx, x, x + w));
        }
        x += w;
    }

    let mut handle = 0u64;
    let snap = cmdbar_publish(
        &mut handle,
        CmdbarRequest {
            width: 1000.0,
            height: 94.0,
            scale: 1.0,
            line_h: LINE_H,
            pad_x: PAD_X,
            pad_y: PAD_Y,
            max_completions: MAX_COMPLETIONS,
            ..Default::default()
        },
        &segs,
        &[],
    );
    let items = cmdbar_read_items(handle, snap.revision, snap.item_count);
    let opt_items: Vec<&CmdbarItem> = items
        .iter()
        .filter(|it| it.kind == CMD_ITEM_OPTION_SEGMENT)
        .collect();
    assert_eq!(opt_items.len(), expected_boxes.len());
    for (it, &(idx, x0, x1)) in opt_items.iter().zip(expected_boxes.iter()) {
        assert_eq!(it.index, idx);
        assert_eq!(it.rect[0], x0);
        assert_eq!(it.rect[2], x1);
        let mid_x = (x0 + x1) * 0.5;
        let mid_y = (it.rect[1] + it.rect[3]) * 0.5;
        let (rc, hit) = cmdbar_hit(handle, snap.revision, mid_x, mid_y);
        assert_eq!(rc, 0);
        assert_eq!(hit.kind, CMD_HIT_OPTION);
        assert_eq!(hit.index, idx);
        assert_eq!(hit.rect, it.rect);
        // Half-open right edge must not hit this option.
        let (rc, right) = cmdbar_hit(handle, snap.revision, x1, mid_y);
        assert_eq!(rc, 0);
        assert_ne!(right.index, idx);
    }
    cmdbar_destroy(handle);
}

#[test]
fn cmdbar_completion_rows_and_divider_hits() {
    // ["Circle", "Cone", None, "Arc"]
    let comp_flags = [
        CMD_COMP_CLICKABLE | CMD_COMP_HIGHLIGHTED,
        CMD_COMP_CLICKABLE,
        0,
        CMD_COMP_CLICKABLE,
    ];
    let mut handle = 0u64;
    let snap = cmdbar_publish(
        &mut handle,
        CmdbarRequest {
            flags: CMD_REQ_SHOW_COMPLETIONS,
            width: 600.0,
            height: 94.0,
            scale: 1.0,
            line_h: LINE_H,
            pad_x: PAD_X,
            pad_y: PAD_Y,
            max_completions: MAX_COMPLETIONS,
            ..Default::default()
        },
        &[],
        &comp_flags,
    );
    let items = cmdbar_read_items(handle, snap.revision, snap.item_count);
    let comp_items: Vec<&CmdbarItem> = items
        .iter()
        .filter(|it| it.kind == CMD_ITEM_COMPLETION_ROW)
        .collect();
    assert_eq!(comp_items.len(), 4);
    for (i, it) in comp_items.iter().enumerate() {
        let expected_y = PAD_Y + LINE_H * ((i + 1) as f64);
        assert_eq!(it.rect[1], expected_y);
        let mid_y = expected_y + LINE_H * 0.5;
        let (rc, hit) = cmdbar_hit(handle, snap.revision, 50.0, mid_y);
        assert_eq!(rc, 0);
        if i == 2 {
            assert_eq!(hit.kind, CMD_HIT_BACKGROUND);
            assert_eq!(hit.index, -1);
        } else {
            assert_eq!(hit.kind, CMD_HIT_COMPLETION);
            assert_eq!(hit.index, i as i64);
            assert_eq!(hit.rect, it.rect);
        }
    }
    cmdbar_destroy(handle);
}

#[test]
fn cmdbar_resize_dpi_clipping_scroll_stale_and_nan() {
    let raw_segments: [(&str, i64); 6] = [
        ("Cmd ", -1),
        ("Alpha", 0),
        (" ", -1),
        ("BetaLongOption", 1),
        (" ", -1),
        ("Gamma", 2),
    ];
    let segs: Vec<CmdbarSegment> = raw_segments
        .iter()
        .map(|(t, idx)| CmdbarSegment {
            width: 7.0 * (t.len() as f64),
            option_index: *idx,
            flags: 0,
            reserved: 0,
        })
        .collect();

    let mut handle = 0u64;
    let s1 = cmdbar_publish(
        &mut handle,
        CmdbarRequest {
            flags: CMD_REQ_SCALE_METRICS,
            width: 140.0,
            height: 94.0,
            scale: 1.0,
            line_h: LINE_H,
            pad_x: PAD_X,
            pad_y: PAD_Y,
            history_count: 12,
            scroll_offset: 2,
            max_completions: MAX_COMPLETIONS,
            ..Default::default()
        },
        &segs,
        &[],
    );
    assert_eq!(s1.revision, 1);
    assert_eq!(s1.scroll_offset, 2);
    let items1 = cmdbar_read_items(handle, s1.revision, s1.item_count);
    let opts1: Vec<&CmdbarItem> = items1
        .iter()
        .filter(|it| it.kind == CMD_ITEM_OPTION_SEGMENT)
        .collect();
    assert_eq!(opts1.len(), 2);
    assert_eq!(opts1[1].rect[2], 132.0);
    assert_ne!(opts1[1].flags & CMD_ITEM_FLAG_CLIPPED, 0);
    let (rc, hit_in) = cmdbar_hit(handle, s1.revision, 131.5, 10.0);
    assert_eq!(rc, 0);
    assert_eq!(hit_in.kind, CMD_HIT_OPTION);
    assert_eq!(hit_in.index, 1);
    let (rc, hit_edge) = cmdbar_hit(handle, s1.revision, 132.0, 10.0);
    assert_eq!(rc, 0);
    assert_eq!(hit_edge.kind, CMD_HIT_BACKGROUND);

    // DPI=2.0 + resize + scroll clamp -> revision 2; s1 rejected as stale (rc=2).
    let s2 = cmdbar_publish(
        &mut handle,
        CmdbarRequest {
            flags: CMD_REQ_SCALE_METRICS,
            width: 400.0,
            height: 200.0,
            scale: 2.0,
            line_h: LINE_H,
            pad_x: PAD_X,
            pad_y: PAD_Y,
            history_count: 12,
            scroll_offset: 999,
            max_completions: MAX_COMPLETIONS,
            ..Default::default()
        },
        &segs,
        &[],
    );
    assert_eq!(s2.revision, 2);
    assert_eq!(s2.effective_scale, 2.0);
    assert_eq!(s2.effective_line_h, 32.0);
    assert_eq!(s2.scroll_offset, s2.max_scroll);

    let mut dummy = [CmdbarItem::default(); 4];
    let mut total = 0usize;
    assert_eq!(
        unsafe {
            narwhal_ui_cmdbar_read(handle, s1.revision, 0, dummy.as_mut_ptr(), 4, &mut total)
        },
        2
    );
    assert_eq!(cmdbar_hit(handle, s1.revision, 50.0, 10.0).0, 2);
    assert_eq!(cmdbar_hit(handle, s2.revision, f64::NAN, 10.0).0, 1);

    // Multi-cycle publish+read+hit stability.
    for i in 0..100u64 {
        let s = cmdbar_publish(
            &mut handle,
            CmdbarRequest {
                width: 800.0 + ((i % 50) as f64),
                height: 94.0,
                scale: 1.0,
                line_h: LINE_H,
                pad_x: PAD_X,
                pad_y: PAD_Y,
                history_count: 20,
                scroll_offset: i % 5,
                max_completions: MAX_COMPLETIONS,
                ..Default::default()
            },
            &segs,
            &[],
        );
        let items = cmdbar_read_items(handle, s.revision, s.item_count);
        assert!(items.len() > 3);
        let (rc, hit) = cmdbar_hit(handle, s.revision, 80.0, 10.0);
        assert_eq!(rc, 0);
        assert_ne!(hit.kind, CMD_HIT_OUTSIDE);
    }
    cmdbar_destroy(handle);
}

fn entry(label: Option<&str>) -> CompletionEntryInput {
    match label {
        Some(s) => CompletionEntryInput {
            label_width: 7.0 * (s.len() as f64),
            flags: COMP_ENTRY_CLICKABLE,
            reserved: 0,
        },
        None => CompletionEntryInput {
            label_width: 0.0,
            flags: 0,
            reserved: 0,
        },
    }
}

#[test]
fn completion_overlay_divider_and_highlight_nudge() {
    assert_eq!(unsafe { narwhal_ui_completion_abi() }, 1);
    let matches: [Option<&str>; 7] = [
        Some("Circle"),
        Some("Cone"),
        Some("Copy"),
        Some("Curve"),
        Some("Cylinder"),
        None,
        Some("Arc"),
    ];
    let entries: Vec<CompletionEntryInput> = matches.iter().map(|&m| entry(m)).collect();
    let mut handle = 0u64;
    for usable_h in [12i64, 16, 48, 80, 240, 400] {
        let cap = ((usable_h / 16).max(0) as usize).min(12);
        let mut ref_names: Vec<Option<&str>> = matches[..cap.min(matches.len())].to_vec();
        while ref_names.last().is_some_and(Option::is_none) {
            ref_names.pop();
        }
        let snap = completion_publish(
            &mut handle,
            CompletionRequest {
                flags: COMP_REQ_CLAMP_HIGHLIGHT,
                anchor_x: 20.0,
                anchor_y: usable_h as f64,
                bounds_width: 800.0,
                bounds_height: usable_h as f64,
                scale: 1.0,
                line_h: LINE_H,
                pad_x: 12.0,
                pad_y: PAD_Y,
                min_width: 260.0,
                max_width: 420.0,
                max_rows: 12,
                highlighted_index: 5, // divider
                ..Default::default()
            },
            &entries,
        );
        assert_eq!(snap.visible_rows as usize, ref_names.len());
        let items = completion_read_items(handle, snap.revision, snap.item_count);
        let rows: Vec<&CompletionItem> =
            items.iter().filter(|it| it.kind == COMP_ITEM_ROW).collect();
        assert_eq!(rows.len(), ref_names.len());
        for (i, (it, &ref_name)) in rows.iter().zip(ref_names.iter()).enumerate() {
            let ref_y = (usable_h as f64) - ((i + 1) as f64) * LINE_H;
            assert_eq!(matches[it.index as usize], ref_name);
            assert_eq!(it.rect[0], 20.0);
            assert_eq!(it.rect[1], ref_y);
            assert_eq!(it.rect[2], 280.0);
            assert_eq!(it.rect[3], ref_y + LINE_H);
        }
        if !ref_names.is_empty() {
            assert!(matches[rows.last().unwrap().index as usize].is_some());
            assert!(matches[snap.highlighted_index as usize].is_some());
        }
    }
    completion_destroy(handle);
}

#[test]
fn completion_auto_width_bounds() {
    let mut handle = 0u64;
    let base = CompletionRequest {
        flags: COMP_REQ_AUTO_WIDTH | COMP_REQ_CLAMP_HIGHLIGHT,
        anchor_x: 10.0,
        anchor_y: 300.0,
        bounds_width: 800.0,
        bounds_height: 300.0,
        scale: 1.0,
        line_h: LINE_H,
        pad_x: 12.0,
        pad_y: PAD_Y,
        min_width: 260.0,
        max_width: 420.0,
        max_rows: 12,
        ..Default::default()
    };

    // 33 chars * 7 + 24 = 255 < 260 -> clamped to min_width 260.
    let e1 = [
        entry(Some("Line")),
        entry(None),
        entry(Some("VeryLongCommandNameForMeasurement")),
    ];
    let s1 = completion_publish(&mut handle, base, &e1);
    assert_eq!(s1.effective_width, 260.0);

    // 50 chars * 7 + 24 = 374 -> exact width 374, popup_rect (10, 268, 384, 300).
    let long50 = "A".repeat(50);
    let e2 = [entry(Some("Line")), entry(Some(&long50))];
    let s2 = completion_publish(&mut handle, base, &e2);
    assert_eq!(s2.effective_width, 374.0);
    assert_eq!(s2.popup_rect, [10.0, 268.0, 384.0, 300.0]);

    // 80 chars * 7 + 24 = 584 > 420 -> capped at max_width 420.
    let huge80 = "B".repeat(80);
    let e3 = [entry(Some(&huge80))];
    let s3 = completion_publish(&mut handle, base, &e3);
    assert_eq!(s3.effective_width, 420.0);

    completion_destroy(handle);
}

#[test]
fn completion_resize_dpi_clipping_scroll_stale_and_empty() {
    let entries = [
        entry(Some("Alpha")),
        entry(None),
        entry(Some("Beta")),
        entry(Some("Gamma")),
        entry(None),
        entry(Some("Delta")),
        entry(Some("Epsilon")),
    ];
    let mut handle = 0u64;
    let s1 = completion_publish(
        &mut handle,
        CompletionRequest {
            flags: COMP_REQ_SCALE_METRICS | COMP_REQ_CLAMP_HIGHLIGHT,
            anchor_x: 40.0,
            anchor_y: 68.0,
            bounds_width: 180.0,
            bounds_height: 68.0,
            scale: 1.0,
            line_h: LINE_H,
            pad_x: 12.0,
            pad_y: PAD_Y,
            min_width: 260.0,
            max_width: 420.0,
            max_rows: 12,
            scroll_offset: 0,
            highlighted_index: 1, // divider -> nudges to 2 (Beta)
            ..Default::default()
        },
        &entries,
    );
    assert_eq!(s1.revision, 1);
    assert_eq!(s1.max_rows_fit, 4);
    assert_eq!(s1.max_scroll, 3);
    assert_eq!(s1.visible_rows, 4);
    assert_eq!(s1.highlighted_index, 2);
    assert_eq!(s1.popup_rect, [40.0, 4.0, 180.0, 68.0]);
    let items1 = completion_read_items(handle, s1.revision, s1.item_count);
    let rows1: Vec<&CompletionItem> = items1
        .iter()
        .filter(|it| it.kind == COMP_ITEM_ROW)
        .collect();
    assert_eq!(rows1.len(), 4);
    assert!(rows1
        .iter()
        .all(|it| it.flags & COMP_ITEM_FLAG_CLIPPED != 0));

    let (rc, h_in) = completion_hit(handle, s1.revision, 179.999, 60.0);
    assert_eq!(rc, 0);
    assert_eq!(h_in.kind, COMP_HIT_ROW);
    assert_eq!(h_in.index, 0);
    let (rc, h_edge) = completion_hit(handle, s1.revision, 180.0, 60.0);
    assert_eq!(rc, 0);
    assert_eq!(h_edge.kind, COMP_HIT_OUTSIDE);
    let (rc, h_div) = completion_hit(handle, s1.revision, 100.0, 44.0);
    assert_eq!(rc, 0);
    assert_eq!(h_div.kind, COMP_HIT_DIVIDER);
    assert_eq!(h_div.index, 1);

    // DPI=2.0 + resize + scroll clamp -> revision 2; s1 rejected as stale (rc=2).
    let s2 = completion_publish(
        &mut handle,
        CompletionRequest {
            flags: COMP_REQ_SCALE_METRICS | COMP_REQ_CLAMP_X | COMP_REQ_CLAMP_HIGHLIGHT,
            anchor_x: 40.0,
            anchor_y: 200.0,
            bounds_width: 600.0,
            bounds_height: 200.0,
            scale: 2.0,
            line_h: LINE_H,
            pad_x: 12.0,
            pad_y: PAD_Y,
            min_width: 260.0,
            max_width: 420.0,
            max_rows: 12,
            scroll_offset: 999,
            highlighted_index: 10,
            ..Default::default()
        },
        &entries,
    );
    assert_eq!(s2.revision, 2);
    assert_eq!(s2.effective_scale, 2.0);
    assert_eq!(s2.effective_line_h, 32.0);
    assert_eq!(s2.effective_width, 520.0);
    assert_eq!(s2.max_rows_fit, 6);
    assert_eq!(s2.max_scroll, 1);
    assert_eq!(s2.scroll_offset, 1);
    assert_eq!(s2.highlighted_index, 6);

    let mut dummy = [CompletionItem::default(); 4];
    let mut total = 0usize;
    assert_eq!(
        unsafe {
            narwhal_ui_completion_read(handle, s1.revision, 0, dummy.as_mut_ptr(), 4, &mut total)
        },
        2
    );
    assert_eq!(completion_hit(handle, s1.revision, 50.0, 50.0).0, 2);
    assert_eq!(completion_hit(handle, s2.revision, f64::NAN, 10.0).0, 1);

    // Empty popup.
    let empty = completion_publish(
        &mut handle,
        CompletionRequest {
            anchor_x: 10.0,
            anchor_y: 300.0,
            bounds_width: 800.0,
            bounds_height: 300.0,
            scale: 1.0,
            line_h: LINE_H,
            pad_x: 12.0,
            pad_y: PAD_Y,
            min_width: 260.0,
            max_width: 420.0,
            max_rows: 12,
            ..Default::default()
        },
        &[],
    );
    assert_eq!(empty.visible_rows, 0);
    assert_eq!(empty.popup_rect, [0.0; 4]);
    assert_eq!(empty.highlighted_index, -1);
    assert_eq!(
        completion_hit(handle, empty.revision, 20.0, 290.0).1.kind,
        COMP_HIT_OUTSIDE
    );

    // Draw-hit identity for ["Box", "Cone", None, "Sphere"].
    let pop_entries = [
        entry(Some("Box")),
        entry(Some("Cone")),
        entry(None),
        entry(Some("Sphere")),
    ];
    let snap = completion_publish(
        &mut handle,
        CompletionRequest {
            anchor_x: 25.0,
            anchor_y: 300.0,
            bounds_width: 800.0,
            bounds_height: 300.0,
            scale: 1.0,
            line_h: LINE_H,
            pad_x: 12.0,
            pad_y: PAD_Y,
            min_width: 260.0,
            max_width: 420.0,
            max_rows: 12,
            ..Default::default()
        },
        &pop_entries,
    );
    let items = completion_read_items(handle, snap.revision, snap.item_count);
    for (idx, item) in items.iter().enumerate() {
        if item.kind != COMP_ITEM_ROW {
            continue;
        }
        let cx = (item.rect[0] + item.rect[2]) * 0.5;
        let cy = (item.rect[1] + item.rect[3]) * 0.5;
        let (rc, hit) = completion_hit(handle, snap.revision, cx, cy);
        assert_eq!(rc, 0);
        assert_eq!(hit.item_index as usize, idx);
        assert_eq!(hit.rect, item.rect);
        if item.flags & COMP_ITEM_FLAG_CLICKABLE != 0 {
            assert_eq!(hit.kind, COMP_HIT_ROW);
            assert_eq!(hit.index, item.index);
        } else {
            assert_eq!(hit.kind, COMP_HIT_DIVIDER);
        }
    }
    completion_destroy(handle);
}
