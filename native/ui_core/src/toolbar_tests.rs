//! Independent computational, parity-trace, and FFI soundness tests for toolbar layout (#371).

use crate::toolbar::{
    activation_plan, bounded_scroll_offset, button_hover_text, category_icon, context_grid,
    macro_lines_from_steps, scroll_indicator, ToolbarCell, ToolbarCellInput, ToolbarHit, HIT_CELL,
    HIT_FLAG_CHECK_FLYOUT, HIT_FLAG_TAB_ROW, HIT_FLYOUT, HIT_NONE, SIDEBAR_FLYOUT_HOT,
    SIDEBAR_MARK, SIDEBAR_PAD, TAB_PAD_X, TAB_ROW_H,
};
use crate::toolbar_ffi::{
    narwhal_ui_toolbar_abi, narwhal_ui_toolbar_apply, narwhal_ui_toolbar_hit,
    narwhal_ui_toolbar_query, narwhal_ui_toolbar_read, ToolbarReply, ToolbarRequest,
    OP_CREATE_CATEGORY_BOXES, OP_CREATE_CATEGORY_SCROLL, OP_CREATE_CONTEXT_SCROLL,
    OP_CREATE_SCROLL_CELLS, OP_CREATE_TAB_ROW, OP_DESTROY, OP_PUBLISH_CATEGORY_SCROLL,
};
use serde_json::{json, Value};
use std::mem::{size_of, MaybeUninit};

fn apply(
    handle: u64,
    req: &ToolbarRequest,
    widths: &[f64],
    cells: &[ToolbarCellInput],
) -> (u32, ToolbarReply) {
    let mut reply = MaybeUninit::<ToolbarReply>::uninit();
    let status = unsafe {
        narwhal_ui_toolbar_apply(
            handle,
            req,
            size_of::<ToolbarRequest>(),
            if widths.is_empty() {
                std::ptr::null()
            } else {
                widths.as_ptr()
            },
            widths.len(),
            if cells.is_empty() {
                std::ptr::null()
            } else {
                cells.as_ptr()
            },
            cells.len(),
            reply.as_mut_ptr(),
            size_of::<ToolbarReply>(),
        )
    };
    if status == 0 {
        (0, unsafe { reply.assume_init() })
    } else {
        (status, ToolbarReply::default())
    }
}

fn destroy(handle: u64) {
    let req = ToolbarRequest {
        op: OP_DESTROY,
        ..ToolbarRequest::default()
    };
    let (status, _) = apply(handle, &req, &[], &[]);
    assert_eq!(status, 0);
}

fn read_all(handle: u64, revision: u64) -> Vec<ToolbarCell> {
    let mut total: usize = usize::MAX;
    let rc = unsafe {
        narwhal_ui_toolbar_read(handle, revision, 0, std::ptr::null_mut(), 0, &mut total)
    };
    assert_eq!(rc, 0);
    let mut out: Vec<MaybeUninit<ToolbarCell>> = vec![MaybeUninit::uninit(); total];
    let mut total2: usize = 0;
    let rc2 = unsafe {
        narwhal_ui_toolbar_read(
            handle,
            revision,
            0,
            if total == 0 {
                std::ptr::null_mut()
            } else {
                out.as_mut_ptr().cast::<ToolbarCell>()
            },
            total,
            &mut total2,
        )
    };
    assert_eq!(rc2, 0);
    assert_eq!(total2, total);
    out.into_iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn hit(
    handle: u64,
    revision: u64,
    x: f64,
    y: f64,
    flags: u32,
    pad: f64,
    mark: f64,
    hot: f64,
) -> ToolbarHit {
    let mut out = MaybeUninit::<ToolbarHit>::uninit();
    let rc = unsafe {
        narwhal_ui_toolbar_hit(
            handle,
            revision,
            x,
            y,
            flags,
            pad,
            mark,
            hot,
            out.as_mut_ptr(),
            size_of::<ToolbarHit>(),
        )
    };
    assert_eq!(rc, 0);
    unsafe { out.assume_init() }
}

fn query_json(op: u32, payload: &Value) -> Value {
    let bytes = serde_json::to_vec(payload).unwrap();
    let mut needed: usize = usize::MAX;
    let rc = unsafe {
        narwhal_ui_toolbar_query(
            op,
            bytes.as_ptr(),
            bytes.len(),
            std::ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    assert_eq!(rc, 0);
    assert!(needed > 0);
    let mut buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); needed];
    let mut needed2: usize = 0;
    let rc2 = unsafe {
        narwhal_ui_toolbar_query(
            op,
            bytes.as_ptr(),
            bytes.len(),
            buf.as_mut_ptr().cast::<u8>(),
            needed,
            &mut needed2,
        )
    };
    assert_eq!(rc2, 0);
    assert_eq!(needed2, needed);
    let initialized: Vec<u8> = buf
        .into_iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    serde_json::from_slice(&initialized).unwrap()
}

#[test]
fn abi_version_and_struct_sizes() {
    assert_eq!(narwhal_ui_toolbar_abi(), 1);
    assert_eq!(size_of::<ToolbarCellInput>(), 40);
    assert_eq!(size_of::<ToolbarCell>(), 72);
    assert_eq!(size_of::<ToolbarHit>(), 80);
    assert_eq!(size_of::<ToolbarRequest>(), 128);
    assert_eq!(size_of::<ToolbarReply>(), 136);
}

#[test]
fn bounded_scroll_clamping_cases() {
    // Independent hand-computed expectations:
    // content=260, viewport=200 => max_offset=60
    assert_eq!(bounded_scroll_offset(-10.0, 260.0, 200.0), (0.0, 60.0));
    assert_eq!(bounded_scroll_offset(0.0, 260.0, 200.0), (0.0, 60.0));
    assert_eq!(bounded_scroll_offset(35.0, 260.0, 200.0), (35.0, 60.0));
    assert_eq!(bounded_scroll_offset(60.0, 260.0, 200.0), (60.0, 60.0));
    assert_eq!(bounded_scroll_offset(90.0, 260.0, 200.0), (60.0, 60.0));
    // Exact fit: content == viewport => max_offset = 0
    assert_eq!(bounded_scroll_offset(12.0, 177.0, 177.0), (0.0, 0.0));
    // Zero content: stale positive offset clamps to 0
    assert_eq!(bounded_scroll_offset(999.0, 0.0, 200.0), (0.0, 0.0));
    // Negative viewport extent treated as 0
    assert_eq!(bounded_scroll_offset(50.0, 100.0, -20.0), (50.0, 100.0));
}

#[test]
fn category_scroll_clamping_clipping_and_exact_fit() {
    // 3 buttons, w=80, gap=3, pad=7 => extent = 14 + 240 + 6 = 260; viewport w=200 => max_offset=60.
    let req = ToolbarRequest {
        op: OP_CREATE_CATEGORY_SCROLL,
        count: 3,
        viewport: [10.0, 20.0, 210.0, 80.0],
        offset: 90.0,
        item_size: 80.0,
        gap: 3.0,
        pad: 7.0,
        ..ToolbarRequest::default()
    };
    let (rc, reply) = apply(0, &req, &[], &[]);
    assert_eq!(rc, 0);
    assert_eq!(reply.revision, 1);
    assert_eq!(reply.offset, 60.0);
    assert_eq!(reply.max_offset, 60.0);
    assert_eq!(reply.content_extent, 260.0);
    assert_eq!(reply.total, 3);
    assert_eq!(reply.cell_count, 3);

    let cells = read_all(reply.handle, reply.revision);
    assert_eq!(cells[0].index, 0);
    assert_eq!(cells[0].rect, [-43.0, 27.0, 37.0, 73.0]);
    assert_eq!(cells[0].hit_rect, [10.0, 27.0, 37.0, 73.0]);
    assert_eq!(cells[1].rect, [40.0, 27.0, 120.0, 73.0]);
    assert_eq!(cells[2].rect, [123.0, 27.0, 203.0, 73.0]);

    // Hit testing respects clipping, gaps, half-open boundaries
    assert_eq!(
        hit(reply.handle, 1, 5.0, 40.0, 0, 0.0, 0.0, 0.0).kind,
        HIT_NONE
    );
    assert_eq!(
        hit(reply.handle, 1, 38.0, 40.0, 0, 0.0, 0.0, 0.0).kind,
        HIT_NONE
    );
    let h1 = hit(reply.handle, 1, 70.0, 40.0, 0, 0.0, 0.0, 0.0);
    assert_eq!((h1.kind, h1.index), (HIT_CELL, 1));
    assert_eq!(
        hit(reply.handle, 1, 203.0, 40.0, 0, 0.0, 0.0, 0.0).kind,
        HIT_NONE
    );

    // Tab-row hit flag uses full vertical strip [row_bot, row_top] inclusive
    let tab_hit = hit(reply.handle, 1, 70.0, 80.0, HIT_FLAG_TAB_ROW, 0.0, 0.0, 0.0);
    assert_eq!((tab_hit.kind, tab_hit.index), (HIT_CELL, 1));
    assert_eq!(
        hit(reply.handle, 1, 70.0, 19.9, HIT_FLAG_TAB_ROW, 0.0, 0.0, 0.0).kind,
        HIT_NONE
    );

    // Publish revision 2: exact fit for 2 categories (14 + 160 + 3 = 177)
    let req2 = ToolbarRequest {
        op: OP_PUBLISH_CATEGORY_SCROLL,
        count: 2,
        viewport: [0.0, 0.0, 177.0, 60.0],
        offset: 50.0,
        item_size: 80.0,
        gap: 3.0,
        pad: 7.0,
        ..ToolbarRequest::default()
    };
    let (rc2, reply2) = apply(reply.handle, &req2, &[], &[]);
    assert_eq!(rc2, 0);
    assert_eq!(reply2.revision, 2);
    assert_eq!(reply2.offset, 0.0);
    assert_eq!(reply2.max_offset, 0.0);
    assert_eq!(reply2.content_extent, 177.0);

    // Stale revision 1 rejected on both read and hit
    let mut tot = 0usize;
    assert_eq!(
        unsafe { narwhal_ui_toolbar_read(reply.handle, 1, 0, std::ptr::null_mut(), 0, &mut tot) },
        2
    );
    let mut h_out = ToolbarHit::default();
    assert_eq!(
        unsafe {
            narwhal_ui_toolbar_hit(
                reply.handle,
                1,
                70.0,
                40.0,
                0,
                0.0,
                0.0,
                0.0,
                &mut h_out,
                size_of::<ToolbarHit>(),
            )
        },
        2
    );

    // Zero buttons clears stale scroll state
    let req_empty = ToolbarRequest {
        op: OP_PUBLISH_CATEGORY_SCROLL,
        count: 0,
        viewport: [0.0, 0.0, 200.0, 60.0],
        offset: 999.0,
        item_size: 80.0,
        gap: 3.0,
        pad: 7.0,
        ..ToolbarRequest::default()
    };
    let (rc3, reply3) = apply(reply.handle, &req_empty, &[], &[]);
    assert_eq!(rc3, 0);
    assert_eq!(
        (
            reply3.total,
            reply3.cell_count,
            reply3.offset,
            reply3.max_offset,
            reply3.content_extent
        ),
        (0, 0, 0.0, 0.0, 0.0)
    );
    destroy(reply.handle);
}

#[test]
fn context_scroll_clamping_flyout_anchoring_and_exact_fit() {
    // 50 tools, 3 columns, cell=35, gap=3, pad=4 => 17 rows => extent=8+595+48=651, width=8+105+6=119
    let req = ToolbarRequest {
        op: OP_CREATE_CONTEXT_SCROLL,
        count: 50,
        columns: 3,
        viewport: [10.0, 20.0, 129.0, 120.0],
        offset: 9999.0,
        x_offset: 0.0,
        item_size: 35.0,
        gap: 3.0,
        pad: 4.0,
        ..ToolbarRequest::default()
    };
    let (rc, reply) = apply(0, &req, &[], &[]);
    assert_eq!(rc, 0);
    assert_eq!(
        (
            reply.offset,
            reply.max_offset,
            reply.content_extent,
            reply.content_width,
            reply.max_x_offset,
            reply.total
        ),
        (551.0, 551.0, 651.0, 119.0, 0.0, 50)
    );
    let cells = read_all(reply.handle, reply.revision);
    assert_eq!(cells[0].index, 42);
    assert_eq!(cells[0].rect, [14.0, 100.0, 49.0, 135.0]);
    assert_eq!(cells[0].hit_rect, [14.0, 100.0, 49.0, 120.0]);
    let last = cells.last().unwrap();
    assert_eq!(last.index, 49);
    assert_eq!(last.rect, [52.0, 24.0, 87.0, 59.0]);
    destroy(reply.handle);

    // Exact fit (6 tools = 2 rows => 8 + 70 + 3 = 81) vs 1px overflow (height=80)
    let exact = ToolbarRequest {
        op: OP_CREATE_CONTEXT_SCROLL,
        count: 6,
        columns: 3,
        viewport: [0.0, 0.0, 119.0, 81.0],
        offset: 10.0,
        item_size: 35.0,
        gap: 3.0,
        pad: 4.0,
        ..ToolbarRequest::default()
    };
    let (_, r_exact) = apply(0, &exact, &[], &[]);
    assert_eq!((r_exact.offset, r_exact.max_offset), (0.0, 0.0));
    destroy(r_exact.handle);

    let over1 = ToolbarRequest {
        viewport: [0.0, 0.0, 119.0, 80.0],
        ..exact
    };
    let (_, r_over1) = apply(0, &over1, &[], &[]);
    assert_eq!((r_over1.offset, r_over1.max_offset), (1.0, 1.0));
    destroy(r_over1.handle);

    // Flyout corner stays anchored to full unclipped cell
    let partial_req = ToolbarRequest {
        op: OP_CREATE_CONTEXT_SCROLL,
        count: 1,
        columns: 3,
        viewport: [0.0, 0.0, 20.0, 40.0],
        offset: 0.0,
        x_offset: 0.0,
        item_size: 35.0,
        gap: 3.0,
        pad: 4.0,
        ..ToolbarRequest::default()
    };
    let (_, r_partial) = apply(0, &partial_req, &[], &[]);
    let h_cmd = hit(
        r_partial.handle,
        r_partial.revision,
        19.0,
        6.0,
        HIT_FLAG_CHECK_FLYOUT,
        SIDEBAR_PAD,
        SIDEBAR_MARK,
        SIDEBAR_FLYOUT_HOT,
    );
    assert_eq!((h_cmd.kind, h_cmd.index), (HIT_CELL, 0));
    let h_clipped = hit(
        r_partial.handle,
        r_partial.revision,
        37.0,
        6.0,
        HIT_FLAG_CHECK_FLYOUT,
        SIDEBAR_PAD,
        SIDEBAR_MARK,
        SIDEBAR_FLYOUT_HOT,
    );
    assert_eq!(h_clipped.kind, HIT_NONE);
    destroy(r_partial.handle);

    // Scrolling horizontally reveals the flyout corner
    let scrolled_req = ToolbarRequest {
        x_offset: 20.0,
        ..partial_req
    };
    let (_, r_scrolled) = apply(0, &scrolled_req, &[], &[]);
    let h_fly = hit(
        r_scrolled.handle,
        r_scrolled.revision,
        18.0,
        6.0,
        HIT_FLAG_CHECK_FLYOUT,
        SIDEBAR_PAD,
        SIDEBAR_MARK,
        SIDEBAR_FLYOUT_HOT,
    );
    assert_eq!((h_fly.kind, h_fly.index), (HIT_FLYOUT, 0));
    destroy(r_scrolled.handle);
}

#[test]
fn frozen_parity_trace_from_ae1327c4() {
    // Provenance: captured from narwhal3d/toolbars.py at commit
    // ae1327c4f2d8fa905774a6756c76e24d6a80d714 via python before retiring the Python twin.
    let meta = query_json(7, &json!({}));
    assert_eq!(meta["container"], "Narwhal 3D");
    assert_eq!(meta["default_tab"], "Standard");
    let names: Vec<String> = meta["tab_names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names.len(), 15);
    assert_eq!(names[0], "Standard");
    assert_eq!(names[14], "Drafting");
    for name in &names {
        assert!(category_icon(name).is_some(), "missing icon for {name}");
    }
    assert_eq!(category_icon("No Such Category"), None);

    // tab_row_boxes parity
    let widths: Vec<f64> = names.iter().map(|n| (n.len() as f64) * 7.0).collect();
    let req_wide = ToolbarRequest {
        op: OP_CREATE_TAB_ROW,
        width: 10000.0,
        pad: TAB_PAD_X,
        row_top: 100.0,
        row_h: TAB_ROW_H,
        ..ToolbarRequest::default()
    };
    let (rc, r_wide) = apply(0, &req_wide, &widths, &[]);
    assert_eq!(rc, 0);
    assert_eq!((r_wide.cell_count, r_wide.hidden), (15, 0));
    let wide_cells = read_all(r_wide.handle, r_wide.revision);
    assert_eq!((wide_cells[0].rect[0], wide_cells[0].rect[2]), (0.0, 76.0));
    assert_eq!(
        (wide_cells[1].rect[0], wide_cells[1].rect[2]),
        (76.0, 145.0)
    );
    assert_eq!(
        (wide_cells[14].rect[0], wide_cells[14].rect[2]),
        (1197.0, 1273.0)
    );
    assert_eq!(
        hit(
            r_wide.handle,
            1,
            10.0,
            95.0,
            HIT_FLAG_TAB_ROW,
            0.0,
            0.0,
            0.0
        )
        .index,
        0
    );
    assert_eq!(
        hit(
            r_wide.handle,
            1,
            10.0,
            81.9,
            HIT_FLAG_TAB_ROW,
            0.0,
            0.0,
            0.0
        )
        .kind,
        HIT_NONE
    );
    destroy(r_wide.handle);

    let req_lim = ToolbarRequest {
        width: 145.0,
        ..req_wide
    };
    let (_, r_lim) = apply(0, &req_lim, &widths, &[]);
    assert_eq!((r_lim.cell_count, r_lim.hidden), (2, 13));
    destroy(r_lim.handle);

    // category_boxes narrow parity
    let req_cat = ToolbarRequest {
        op: OP_CREATE_CATEGORY_BOXES,
        count: 15,
        width: 500.0,
        item_size: 80.0,
        gap: 2.0,
        x0: 5.0,
        row_top: 60.0,
        row_h: 60.0,
        ..ToolbarRequest::default()
    };
    let (_, r_cat) = apply(0, &req_cat, &[], &[]);
    assert_eq!((r_cat.cell_count, r_cat.hidden), (6, 9));
    let cat_cells = read_all(r_cat.handle, r_cat.revision);
    assert_eq!((cat_cells[0].rect[0], cat_cells[0].rect[2]), (5.0, 85.0));
    assert_eq!((cat_cells[5].rect[0], cat_cells[5].rect[2]), (415.0, 495.0));
    destroy(r_cat.handle);

    // context_grid parity
    assert_eq!(
        context_grid(37, 120.0, 600.0, 35.0, 3, 26.0),
        Ok((35.0, 37))
    );
    assert_eq!(
        context_grid(50, 120.0, 400.0, 35.0, 3, 26.0),
        Ok((26.0, 45))
    );
    let (shrunk, shown) = context_grid(50, 120.0, 500.0, 35.0, 3, 26.0).unwrap();
    assert_eq!(shown, 50);
    assert!((shrunk - 500.0 / 17.0).abs() < 1e-12);

    // scroll_indicator parity
    let top = scroll_indicator([0.0, 0.0, 126.0, 200.0], 0.0, 451.0, 651.0, 6.0, 2.0, 24.0)
        .unwrap()
        .unwrap();
    assert_eq!(top.track, [118.0, 2.0, 124.0, 198.0]);
    assert_eq!(top.thumb[3], 198.0);
    assert!((top.thumb[1] - 137.78494623655914).abs() < 1e-12);
    let bot = scroll_indicator(
        [0.0, 0.0, 126.0, 200.0],
        451.0,
        451.0,
        651.0,
        6.0,
        2.0,
        24.0,
    )
    .unwrap()
    .unwrap();
    assert!((bot.thumb[1] - 2.0).abs() < 1e-12);
    assert_eq!(
        scroll_indicator([0.0, 0.0, 126.0, 200.0], 0.0, 0.0, 43.0, 6.0, 2.0, 24.0).unwrap(),
        None
    );
}

#[test]
fn button_presentation_macro_lines_activation_and_coverage() {
    assert_eq!(
        button_hover_text(
            "Line",
            "Draw line",
            Some("line"),
            Some("polyline"),
            "Draw polyline",
            true,
            false
        ),
        "Draw line\nright-click: Draw polyline - not implemented yet"
    );
    assert_eq!(
        button_hover_text("", "", Some("box"), None, "", false, false),
        "box - not implemented yet"
    );

    let steps = vec![
        json!({"kind": "cancel"}),
        json!({"kind": "command", "name": "Line"}),
        json!({"kind": "command", "name": "Vertical"}),
        json!({"kind": "pause"}),
        json!({"kind": "command", "name": "BothSides"}),
    ];
    assert_eq!(
        macro_lines_from_steps(&steps, "line"),
        Some((vec!["Vertical".to_owned()], true))
    );
    assert_eq!(macro_lines_from_steps(&steps, "arc"), None);

    let (lines, has_rest) = activation_plan(Some("line"), Some("line"), &[], Some(&steps), true);
    assert_eq!(lines, vec!["line".to_owned(), "Vertical".to_owned()]);
    assert!(has_rest);

    let (preset_lines, preset_rest) = activation_plan(
        Some("circle"),
        None,
        &["Radius/Diameter=Diameter".to_owned()],
        Some(&steps),
        false,
    );
    assert_eq!(
        preset_lines,
        vec!["circle".to_owned(), "Radius/Diameter=Diameter".to_owned()]
    );
    assert!(!preset_rest);

    // Coverage query against embedded content.rs
    let cov = query_json(8, &json!({"implemented": ["move", "hide", "booleanunion"]}));
    assert_eq!(cov["total"], 525);
    assert!(cov["enabled"].as_u64().unwrap() >= 3);
}

#[test]
fn maybe_uninit_ffi_ok_short_and_overlap_non_mutation() {
    // Create a 2-cell snapshot via OP_CREATE_SCROLL_CELLS
    let raw = [
        ToolbarCellInput {
            index: 10,
            rect: [0.0, 0.0, 40.0, 40.0],
        },
        ToolbarCellInput {
            index: 11,
            rect: [45.0, 0.0, 85.0, 40.0],
        },
    ];
    let req = ToolbarRequest {
        op: OP_CREATE_SCROLL_CELLS,
        viewport: [0.0, 0.0, 100.0, 50.0],
        ..ToolbarRequest::default()
    };
    let (rc, reply) = apply(0, &req, &[], &raw);
    assert_eq!(rc, 0);
    assert_eq!(reply.cell_count, 2);

    // 1. STATUS_SHORT on read with MaybeUninit sentinel: buffer must NOT be mutated
    let sentinel: [u8; size_of::<ToolbarCell>()] = [0xA5; size_of::<ToolbarCell>()];
    let mut cell_buf = [MaybeUninit::<ToolbarCell>::uninit(); 3];
    unsafe {
        std::ptr::copy_nonoverlapping(
            sentinel.as_ptr(),
            cell_buf[0].as_mut_ptr().cast::<u8>(),
            sentinel.len(),
        );
    }
    let mut total = 0usize;
    let rc_short = unsafe {
        narwhal_ui_toolbar_read(
            reply.handle,
            reply.revision,
            0,
            cell_buf.as_mut_ptr().cast::<ToolbarCell>(),
            3, // > 2 available => STATUS_SHORT (3)
            &mut total,
        )
    };
    assert_eq!(rc_short, 3);
    assert_eq!(total, 2);
    let after_short =
        unsafe { std::slice::from_raw_parts(cell_buf[0].as_ptr().cast::<u8>(), sentinel.len()) };
    assert_eq!(
        after_short, &sentinel,
        "STATUS_SHORT must not mutate output"
    );

    // 2. Overlap rejection on read (output overlaps total) must NOT mutate sentinel
    let mut overlap_buf = [0x5Au8; size_of::<ToolbarCell>() * 2];
    let out_ptr = overlap_buf.as_mut_ptr().cast::<ToolbarCell>();
    let tot_ptr = overlap_buf.as_mut_ptr().cast::<usize>();
    let rc_ov =
        unsafe { narwhal_ui_toolbar_read(reply.handle, reply.revision, 0, out_ptr, 1, tot_ptr) };
    assert_eq!(rc_ov, 1);
    assert!(
        overlap_buf.iter().all(|&b| b == 0x5A),
        "overlap rejection on read must not mutate any byte"
    );

    // 3. STATUS_OK on read with MaybeUninit
    let mut ok_buf = [MaybeUninit::<ToolbarCell>::uninit(); 2];
    let rc_ok = unsafe {
        narwhal_ui_toolbar_read(
            reply.handle,
            reply.revision,
            0,
            ok_buf.as_mut_ptr().cast::<ToolbarCell>(),
            2,
            &mut total,
        )
    };
    assert_eq!(rc_ok, 0);
    assert_eq!(unsafe { ok_buf[0].assume_init() }.index, 10);
    assert_eq!(unsafe { ok_buf[1].assume_init() }.index, 11);

    // 4. Overlap rejection on apply (request overlaps output) must NOT mutate sentinel
    let mut apply_buf = [0x3Cu8; size_of::<ToolbarReply>()];
    let rc_apply_ov = unsafe {
        narwhal_ui_toolbar_apply(
            0,
            apply_buf.as_ptr().cast::<ToolbarRequest>(),
            size_of::<ToolbarRequest>(),
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            apply_buf.as_mut_ptr().cast::<ToolbarReply>(),
            size_of::<ToolbarReply>(),
        )
    };
    assert_eq!(rc_apply_ov, 1);
    assert!(
        apply_buf.iter().all(|&b| b == 0x3C),
        "overlap rejection on apply must not mutate any byte"
    );

    // 5. Query: STATUS_SHORT and overlap rejection with sentinel non-mutation
    let q_in = br#"{"offset":10,"content_extent":100,"viewport_extent":50}"#;
    let mut q_short_buf = [0x7Eu8; 4];
    let mut q_req = 999usize;
    let rc_q_short = unsafe {
        narwhal_ui_toolbar_query(
            0,
            q_in.as_ptr(),
            q_in.len(),
            q_short_buf.as_mut_ptr(),
            q_short_buf.len(),
            &mut q_req,
        )
    };
    assert_eq!(rc_q_short, 3);
    assert!(q_req > 4);
    assert!(
        q_short_buf.iter().all(|&b| b == 0x7E),
        "query STATUS_SHORT must not mutate output"
    );

    let mut q_ov = [0x42u8; 64];
    let rc_q_ov = unsafe {
        narwhal_ui_toolbar_query(
            0,
            q_ov.as_ptr(),
            16,
            q_ov.as_mut_ptr(),
            16,
            q_ov.as_mut_ptr().add(32).cast::<usize>(),
        )
    };
    assert_eq!(rc_q_ov, 1);
    assert!(
        q_ov.iter().all(|&b| b == 0x42),
        "query overlap rejection must not mutate any byte"
    );

    // Non-finite floats rejected before mutation
    let mut h_sentinel = ToolbarHit {
        kind: 99,
        ..ToolbarHit::default()
    };
    let rc_nan = unsafe {
        narwhal_ui_toolbar_hit(
            reply.handle,
            reply.revision,
            f64::NAN,
            10.0,
            0,
            0.0,
            0.0,
            0.0,
            &mut h_sentinel,
            size_of::<ToolbarHit>(),
        )
    };
    assert_eq!(rc_nan, 1);
    assert_eq!(h_sentinel.kind, 99);

    destroy(reply.handle);
}
