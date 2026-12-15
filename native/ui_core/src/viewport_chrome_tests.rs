//! Unit, parity-trace, draw/hit-identity, and MaybeUninit FFI soundness tests
//! for `viewport_chrome` (#369, #212).

use crate::viewport_chrome::{
    ViewportChromeHit, ViewportChromeItem, ViewportChromeOsnapInput, ViewportChromeTabInput,
    HIT_CORNER_BUTTON, HIT_MASK_ALL, HIT_MASK_CORNER_BUTTON, HIT_MASK_OSNAP_PANEL,
    HIT_MASK_TAB_STRIP, HIT_MASK_TITLE_ARROW, HIT_MASK_TITLE_CHIP, HIT_NONE, HIT_OSNAP_ROW,
    HIT_TAB, HIT_TITLE_ARROW, HIT_TITLE_CHIP, ITEM_CORNER_BUTTON, ITEM_OSNAP_PANEL, ITEM_OSNAP_ROW,
    ITEM_TAB, ITEM_TITLE_ARROW, ITEM_TITLE_CHIP, ITEM_TITLE_MENU, MAX_OSNAP_ROWS, MAX_TABS,
    OSNAP_FLAG_IMPLEMENTED, OSNAP_FLAG_ON, PRESENT_CORNER, PRESENT_OSNAP_PANEL, PRESENT_TAB_STRIP,
    PRESENT_TITLE, REQ_EXPLICIT_CORNER_RECT, REQ_EXPLICIT_OSNAP_BOXES, REQ_EXPLICIT_TAB_BOXES,
    REQ_EXPLICIT_TITLE_RECT, REQ_HAS_CORNER, REQ_HAS_OSNAP_PANEL, REQ_HAS_TAB_STRIP, REQ_HAS_TITLE,
    REQ_MAXIMIZED, TAB_FLAG_ACTIVE, TAB_FLAG_ADD,
};
use crate::viewport_chrome_ffi::{
    narwhal_ui_viewport_chrome_abi, narwhal_ui_viewport_chrome_apply,
    narwhal_ui_viewport_chrome_cycle_tab, narwhal_ui_viewport_chrome_hit,
    narwhal_ui_viewport_chrome_read, ViewportChromeReply, ViewportChromeRequest, OP_CREATE,
    OP_DESTROY, OP_PUBLISH,
};
use std::mem::{size_of, MaybeUninit};
use std::ptr;

fn approx_eq(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9
}

fn approx_rect(a: [f64; 4], b: [f64; 4]) -> bool {
    a.iter().zip(b.iter()).all(|(&x, &y)| approx_eq(x, y))
}

fn create_snap(
    req: &ViewportChromeRequest,
    tabs: &[ViewportChromeTabInput],
    osnap: &[ViewportChromeOsnapInput],
) -> ViewportChromeReply {
    let mut reply = MaybeUninit::<ViewportChromeReply>::uninit();
    let rc = unsafe {
        narwhal_ui_viewport_chrome_apply(
            0,
            req,
            size_of::<ViewportChromeRequest>(),
            if tabs.is_empty() {
                ptr::null()
            } else {
                tabs.as_ptr()
            },
            tabs.len(),
            if osnap.is_empty() {
                ptr::null()
            } else {
                osnap.as_ptr()
            },
            osnap.len(),
            reply.as_mut_ptr(),
            size_of::<ViewportChromeReply>(),
        )
    };
    assert_eq!(rc, 0);
    unsafe { reply.assume_init() }
}

fn destroy_snap(handle: u64) {
    let req = ViewportChromeRequest {
        op: OP_DESTROY,
        ..Default::default()
    };
    let mut reply = MaybeUninit::<ViewportChromeReply>::uninit();
    let rc = unsafe {
        narwhal_ui_viewport_chrome_apply(
            handle,
            &req,
            size_of::<ViewportChromeRequest>(),
            ptr::null(),
            0,
            ptr::null(),
            0,
            reply.as_mut_ptr(),
            size_of::<ViewportChromeReply>(),
        )
    };
    assert_eq!(rc, 0);
}

fn read_all_items(handle: u64, revision: u64) -> Vec<ViewportChromeItem> {
    let mut total = MaybeUninit::<usize>::uninit();
    let rc = unsafe {
        narwhal_ui_viewport_chrome_read(handle, revision, 0, ptr::null_mut(), 0, total.as_mut_ptr())
    };
    assert_eq!(rc, 0);
    let count = unsafe { total.assume_init() };
    let mut buf: Vec<MaybeUninit<ViewportChromeItem>> =
        (0..count).map(|_| MaybeUninit::uninit()).collect();
    let mut total2 = MaybeUninit::<usize>::uninit();
    let rc = unsafe {
        narwhal_ui_viewport_chrome_read(
            handle,
            revision,
            0,
            if count == 0 {
                ptr::null_mut()
            } else {
                buf.as_mut_ptr().cast()
            },
            count,
            total2.as_mut_ptr(),
        )
    };
    assert_eq!(rc, 0);
    assert_eq!(unsafe { total2.assume_init() }, count);
    buf.into_iter()
        .map(|m| unsafe { m.assume_init() })
        .collect()
}

fn hit_snap(handle: u64, revision: u64, mask: u32, x: f64, y: f64) -> ViewportChromeHit {
    let mut out = MaybeUninit::<ViewportChromeHit>::uninit();
    let rc = unsafe {
        narwhal_ui_viewport_chrome_hit(
            handle,
            revision,
            mask,
            x,
            y,
            out.as_mut_ptr(),
            size_of::<ViewportChromeHit>(),
        )
    };
    assert_eq!(rc, 0);
    unsafe { out.assume_init() }
}

fn cycle_snap(handle: u64, revision: u64, current: i64, delta: i64) -> i64 {
    let mut out = MaybeUninit::<i64>::uninit();
    let rc = unsafe {
        narwhal_ui_viewport_chrome_cycle_tab(handle, revision, current, delta, out.as_mut_ptr())
    };
    assert_eq!(rc, 0);
    unsafe { out.assume_init() }
}

#[test]
fn abi_version_is_one() {
    assert_eq!(narwhal_ui_viewport_chrome_abi(), 1);
}

/// Frozen parity trace captured from unmodified `narwhal3d/views.py` at commit
/// `ae1327c4f2d8fa905774a6756c76e24d6a80d714` plus independently derived closed-form
/// geometry assertions across the 4x4 `(pane_size x DPI)` fixture grid.
#[test]
fn fixture_grid_draw_hit_identity_and_frozen_parity_trace() {
    // Frozen trace entries: (w, h, dpi, expected_title_rect, expected_arrow_rect, expected_corner_rect)
    type GridCase = (f64, f64, f64, [f64; 4], [f64; 4], [f64; 4]);
    let frozen_grid: &[GridCase] = &[
        (
            320.0,
            200.0,
            1.0,
            [6.0, 165.0, 98.0, 190.0],
            [98.0, 165.0, 118.0, 190.0],
            [294.0, 174.0, 314.0, 194.0],
        ),
        (
            320.0,
            200.0,
            1.25,
            [7.5, 156.25, 122.5, 187.5],
            [122.5, 156.25, 147.5, 187.5],
            [287.5, 167.5, 312.5, 192.5],
        ),
        (
            320.0,
            200.0,
            1.5,
            [9.0, 147.5, 147.0, 185.0],
            [147.0, 147.5, 177.0, 185.0],
            [281.0, 161.0, 311.0, 191.0],
        ),
        (
            320.0,
            200.0,
            2.0,
            [12.0, 130.0, 196.0, 180.0],
            [196.0, 130.0, 236.0, 180.0],
            [268.0, 148.0, 308.0, 188.0],
        ),
        (
            640.0,
            400.0,
            1.0,
            [6.0, 365.0, 98.0, 390.0],
            [98.0, 365.0, 118.0, 390.0],
            [614.0, 374.0, 634.0, 394.0],
        ),
        (
            640.0,
            400.0,
            1.25,
            [7.5, 356.25, 122.5, 387.5],
            [122.5, 356.25, 147.5, 387.5],
            [607.5, 367.5, 632.5, 392.5],
        ),
        (
            640.0,
            400.0,
            1.5,
            [9.0, 347.5, 147.0, 385.0],
            [147.0, 347.5, 177.0, 385.0],
            [601.0, 361.0, 631.0, 391.0],
        ),
        (
            640.0,
            400.0,
            2.0,
            [12.0, 330.0, 196.0, 380.0],
            [196.0, 330.0, 236.0, 380.0],
            [588.0, 348.0, 628.0, 388.0],
        ),
        (
            1280.0,
            720.0,
            1.0,
            [6.0, 685.0, 98.0, 710.0],
            [98.0, 685.0, 118.0, 710.0],
            [1254.0, 694.0, 1274.0, 714.0],
        ),
        (
            1280.0,
            720.0,
            1.25,
            [7.5, 676.25, 122.5, 707.5],
            [122.5, 676.25, 147.5, 707.5],
            [1247.5, 687.5, 1272.5, 712.5],
        ),
        (
            1280.0,
            720.0,
            1.5,
            [9.0, 667.5, 147.0, 705.0],
            [147.0, 667.5, 177.0, 705.0],
            [1241.0, 681.0, 1271.0, 711.0],
        ),
        (
            1280.0,
            720.0,
            2.0,
            [12.0, 650.0, 196.0, 700.0],
            [196.0, 650.0, 236.0, 700.0],
            [1228.0, 668.0, 1268.0, 708.0],
        ),
        (
            1920.0,
            1080.0,
            1.0,
            [6.0, 1045.0, 98.0, 1070.0],
            [98.0, 1045.0, 118.0, 1070.0],
            [1894.0, 1054.0, 1914.0, 1074.0],
        ),
        (
            1920.0,
            1080.0,
            1.25,
            [7.5, 1036.25, 122.5, 1067.5],
            [122.5, 1036.25, 147.5, 1067.5],
            [1887.5, 1047.5, 1912.5, 1072.5],
        ),
        (
            1920.0,
            1080.0,
            1.5,
            [9.0, 1027.5, 147.0, 1065.0],
            [147.0, 1027.5, 177.0, 1065.0],
            [1881.0, 1041.0, 1911.0, 1071.0],
        ),
        (
            1920.0,
            1080.0,
            2.0,
            [12.0, 1010.0, 196.0, 1060.0],
            [196.0, 1010.0, 236.0, 1060.0],
            [1868.0, 1028.0, 1908.0, 1068.0],
        ),
    ];

    for &(w, h, dpi, exp_tr, exp_ar, exp_cr) in frozen_grid {
        let lp = 16.0 * dpi;
        let px = 10.0 * dpi;
        let py = 6.0 * dpi;
        let tw = 72.0 * dpi;
        let th = 13.0 * dpi;
        let aw = 20.0 * dpi;
        let ahalf = 4.0 * dpi;
        let ah = 4.0 * dpi;
        let cs = 20.0 * dpi;
        let ci = 6.0 * dpi;

        let req = ViewportChromeRequest {
            op: OP_CREATE,
            flags: REQ_HAS_TITLE | REQ_HAS_CORNER,
            region_w: w,
            region_h: h,
            text_w: tw,
            text_h: th,
            label_pad: lp,
            chip_pad_x: px,
            chip_pad_y: py,
            arrow_w: aw,
            arrow_half: ahalf,
            arrow_h: ah,
            corner_size: cs,
            corner_inset: ci,
            ..Default::default()
        };
        let reply = create_snap(&req, &[], &[]);
        assert_eq!(reply.present_mask, PRESENT_TITLE | PRESENT_CORNER);
        assert!(approx_rect(reply.title_rect, exp_tr));
        assert!(approx_rect(reply.arrow_rect, exp_ar));
        assert!(approx_rect(
            reply.menu_rect,
            [exp_tr[0], exp_tr[1], exp_ar[2], exp_tr[3]]
        ));
        assert!(approx_rect(reply.corner_rect, exp_cr));
        assert_eq!(reply.corner_glyph_count, 4);

        // Independently derived closed-form check for triangle apex & base
        let acx = (exp_ar[0] + exp_ar[2]) / 2.0;
        let acy = (exp_ar[1] + exp_ar[3]) / 2.0;
        assert!(approx_eq(reply.arrow_triangle[0][0], acx - ahalf));
        assert!(approx_eq(reply.arrow_triangle[0][1], acy + ah / 2.0));
        assert!(approx_eq(reply.arrow_triangle[1][0], acx + ahalf));
        assert!(approx_eq(reply.arrow_triangle[1][1], acy + ah / 2.0));
        assert!(approx_eq(reply.arrow_triangle[2][0], acx));
        assert!(approx_eq(reply.arrow_triangle[2][1], acy - ah / 2.0));

        // Draw/hit identity: every drawn item rect matches the hit-test rect verbatim
        let items = read_all_items(reply.handle, reply.revision);
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].kind, ITEM_TITLE_CHIP);
        assert_eq!(items[1].kind, ITEM_TITLE_ARROW);
        assert_eq!(items[2].kind, ITEM_TITLE_MENU);
        assert_eq!(items[3].kind, ITEM_CORNER_BUTTON);

        let chip_cx = (items[0].rect[0] + items[0].rect[2]) / 2.0;
        let chip_cy = (items[0].rect[1] + items[0].rect[3]) / 2.0;
        let h_chip = hit_snap(
            reply.handle,
            reply.revision,
            HIT_MASK_TITLE_CHIP,
            chip_cx,
            chip_cy,
        );
        assert_eq!(h_chip.kind, HIT_TITLE_CHIP);
        assert_eq!(h_chip.rect, items[0].rect);
        // Inclusive boundary checks on title chip
        assert_eq!(
            hit_snap(
                reply.handle,
                reply.revision,
                HIT_MASK_TITLE_CHIP,
                items[0].rect[0],
                items[0].rect[1]
            )
            .kind,
            HIT_TITLE_CHIP
        );
        assert_eq!(
            hit_snap(
                reply.handle,
                reply.revision,
                HIT_MASK_TITLE_CHIP,
                items[0].rect[2],
                items[0].rect[3]
            )
            .kind,
            HIT_TITLE_CHIP
        );
        assert_eq!(
            hit_snap(
                reply.handle,
                reply.revision,
                HIT_MASK_TITLE_CHIP,
                items[0].rect[0] - 0.01,
                chip_cy
            )
            .kind,
            HIT_NONE
        );

        let arr_cx = (items[1].rect[0] + items[1].rect[2]) / 2.0;
        let arr_cy = (items[1].rect[1] + items[1].rect[3]) / 2.0;
        let h_arr = hit_snap(
            reply.handle,
            reply.revision,
            HIT_MASK_TITLE_ARROW,
            arr_cx,
            arr_cy,
        );
        assert_eq!(h_arr.kind, HIT_TITLE_ARROW);
        assert_eq!(h_arr.rect, items[1].rect);
        // Arrow wins over chip on shared edge when HIT_MASK_ALL is queried
        let h_shared = hit_snap(
            reply.handle,
            reply.revision,
            HIT_MASK_ALL,
            items[1].rect[0],
            arr_cy,
        );
        assert_eq!(h_shared.kind, HIT_TITLE_ARROW);
        assert_eq!(h_shared.rect, items[1].rect);

        let cor_cx = (items[3].rect[0] + items[3].rect[2]) / 2.0;
        let cor_cy = (items[3].rect[1] + items[3].rect[3]) / 2.0;
        let h_cor = hit_snap(
            reply.handle,
            reply.revision,
            HIT_MASK_CORNER_BUTTON,
            cor_cx,
            cor_cy,
        );
        assert_eq!(h_cor.kind, HIT_CORNER_BUTTON);
        assert_eq!(h_cor.rect, items[3].rect);

        destroy_snap(reply.handle);
    }
}

#[test]
fn corner_glyph_maximized_has_six_segments_inside_rect() {
    let rect = [574.0, 374.0, 594.0, 394.0];
    let req = ViewportChromeRequest {
        op: OP_CREATE,
        flags: REQ_EXPLICIT_CORNER_RECT | REQ_MAXIMIZED,
        explicit_corner_rect: rect,
        ..Default::default()
    };
    let reply = create_snap(&req, &[], &[]);
    assert_eq!(reply.corner_glyph_count, 6);
    for seg in &reply.corner_glyph_segments[..6] {
        assert!(rect[0] <= seg[0] && seg[0] <= rect[2]);
        assert!(rect[1] <= seg[1] && seg[1] <= rect[3]);
        assert!(rect[0] <= seg[2] && seg[2] <= rect[2]);
        assert!(rect[1] <= seg[3] && seg[3] <= rect[3]);
    }
    destroy_snap(reply.handle);
}

#[test]
fn tab_strip_layout_hit_and_wheel_cycling_1_4_6_and_localized() {
    // 1, 4, 6 tabs + long localized label (46 chars * 7.0 = 322.0 text width)
    let cases: &[(&str, &[f64])] = &[
        ("1tab", &[77.0]),
        ("4tab", &[77.0, 21.0, 35.0, 35.0]),
        ("6tab", &[77.0, 21.0, 35.0, 35.0, 28.0, 42.0]),
        ("loc", &[322.0, 21.0]),
    ];

    for &(name, widths) in cases {
        let mut tab_inputs: Vec<ViewportChromeTabInput> = widths
            .iter()
            .enumerate()
            .map(|(i, &tw)| ViewportChromeTabInput {
                text_width: tw,
                explicit_x0: 0.0,
                explicit_x1: 0.0,
                flags: if i == 0 { TAB_FLAG_ACTIVE } else { 0 },
                reserved: 0,
            })
            .collect();
        // Add "+" tab last
        tab_inputs.push(ViewportChromeTabInput {
            text_width: 7.0,
            explicit_x0: 0.0,
            explicit_x1: 0.0,
            flags: TAB_FLAG_ADD,
            reserved: 0,
        });

        let req = ViewportChromeRequest {
            op: OP_CREATE,
            flags: REQ_HAS_TAB_STRIP,
            tab_strip_x0: 100.0,
            tab_strip_y: 20.0,
            tab_h: 18.0,
            tab_pad_x: 10.0,
            tab_gap: 1.0,
            ..Default::default()
        };
        let reply = create_snap(&req, &tab_inputs, &[]);
        assert_eq!(reply.present_mask, PRESENT_TAB_STRIP, "{name}");
        assert_eq!(reply.tab_count, tab_inputs.len() as u64, "{name}");

        let items = read_all_items(reply.handle, reply.revision);
        assert_eq!(items.len(), tab_inputs.len());
        let mut expected_x = 100.0;
        for (i, item) in items.iter().enumerate() {
            assert_eq!(item.kind, ITEM_TAB);
            assert_eq!(item.index, i as i64);
            let w = tab_inputs[i].text_width + 20.0;
            assert!(approx_rect(
                item.rect,
                [expected_x, 20.0, expected_x + w, 38.0]
            ));
            // Draw/hit identity on center and left/bottom inclusive edges
            let h_mid = hit_snap(
                reply.handle,
                reply.revision,
                HIT_MASK_TAB_STRIP,
                expected_x + w * 0.5,
                29.0,
            );
            assert_eq!(h_mid.kind, HIT_TAB);
            assert_eq!(h_mid.index, i as i64);
            assert_eq!(h_mid.rect, item.rect);
            assert_eq!(
                hit_snap(
                    reply.handle,
                    reply.revision,
                    HIT_MASK_TAB_STRIP,
                    expected_x,
                    20.0
                )
                .index,
                i as i64
            );
            // Half-open right and top edges must miss
            assert_eq!(
                hit_snap(
                    reply.handle,
                    reply.revision,
                    HIT_MASK_TAB_STRIP,
                    expected_x + w,
                    29.0
                )
                .kind,
                HIT_NONE
            );
            assert_eq!(
                hit_snap(
                    reply.handle,
                    reply.revision,
                    HIT_MASK_TAB_STRIP,
                    expected_x + w * 0.5,
                    38.0
                )
                .kind,
                HIT_NONE
            );
            expected_x += w + 1.0;
        }

        // Cycle forward/backward/wraparound skipping TAB_FLAG_ADD
        let n_real = widths.len() as i64;
        assert_eq!(cycle_snap(reply.handle, reply.revision, 0, 1), 1 % n_real);
        assert_eq!(cycle_snap(reply.handle, reply.revision, 0, -1), n_real - 1);
        assert_eq!(cycle_snap(reply.handle, reply.revision, n_real - 1, 1), 0);
        // Unknown current (-1) or Add tab index goes to 0 for delta>0, last for delta<=0
        assert_eq!(cycle_snap(reply.handle, reply.revision, -1, 1), 0);
        assert_eq!(cycle_snap(reply.handle, reply.revision, -1, -1), n_real - 1);
        assert_eq!(cycle_snap(reply.handle, reply.revision, n_real, 1), 0);
        assert_eq!(
            cycle_snap(reply.handle, reply.revision, n_real, -1),
            n_real - 1
        );
        // Extreme i64::MIN / i64::MAX must never overflow
        let c_max = cycle_snap(reply.handle, reply.revision, 0, i64::MAX);
        assert!((0..n_real).contains(&c_max));
        let c_min = cycle_snap(reply.handle, reply.revision, 0, i64::MIN);
        assert!((0..n_real).contains(&c_min));

        destroy_snap(reply.handle);
    }

    // Add-only strip returns -1
    let only_add = [ViewportChromeTabInput {
        text_width: 7.0,
        flags: TAB_FLAG_ADD,
        ..Default::default()
    }];
    let req = ViewportChromeRequest {
        op: OP_CREATE,
        flags: REQ_HAS_TAB_STRIP,
        tab_h: 18.0,
        tab_pad_x: 10.0,
        ..Default::default()
    };
    let reply = create_snap(&req, &only_add, &[]);
    assert_eq!(cycle_snap(reply.handle, reply.revision, 0, 1), -1);
    destroy_snap(reply.handle);
}

#[test]
fn osnap_panel_layout_and_half_open_hit_boundaries() {
    let rows: Vec<ViewportChromeOsnapInput> = (0..13)
        .map(|i| ViewportChromeOsnapInput {
            explicit_rect: [0.0; 4],
            flags: if i == 0 {
                OSNAP_FLAG_ON | OSNAP_FLAG_IMPLEMENTED
            } else {
                OSNAP_FLAG_IMPLEMENTED
            },
            reserved: 0,
        })
        .collect();
    let req = ViewportChromeRequest {
        op: OP_CREATE,
        flags: REQ_HAS_OSNAP_PANEL,
        osnap_x0: 0.0,
        osnap_y_bottom: 24.0,
        osnap_width: 117.0,
        osnap_row_h: 20.0,
        osnap_title_h: 24.0,
        osnap_pad: 6.0,
        osnap_box: 13.0,
        ..Default::default()
    };
    let reply = create_snap(&req, &[], &rows);
    assert_eq!(reply.present_mask, PRESENT_OSNAP_PANEL);
    assert_eq!(reply.osnap_row_count, 13);
    // Frozen trace from ae1327c4: height13 = 296, first = (0, 270, 117, 290), last = (0, 30, 117, 50)
    assert!(approx_eq(reply.osnap_total_height, 296.0));
    assert!(approx_rect(
        reply.osnap_panel_rect,
        [0.0, 24.0, 117.0, 320.0]
    ));
    assert!(approx_rect(
        reply.osnap_header_rect,
        [0.0, 296.0, 117.0, 320.0]
    ));

    let items = read_all_items(reply.handle, reply.revision);
    assert_eq!(items.len(), 14); // 1 panel + 13 rows
    assert_eq!(items[0].kind, ITEM_OSNAP_PANEL);
    assert_eq!(items[1].kind, ITEM_OSNAP_ROW);
    assert!(approx_rect(items[1].rect, [0.0, 270.0, 117.0, 290.0]));
    assert!(approx_rect(items[13].rect, [0.0, 30.0, 117.0, 50.0]));

    // Checkbox aux_rect for row 0: cx = 0 + 6 = 6, cy = 270 + floor((20-13)/2) = 273
    assert!(approx_rect(items[1].aux_rect, [6.0, 273.0, 19.0, 286.0]));

    // Half-open boundary checks between row 0 (270..290) and row 1 (250..270)
    let h0 = hit_snap(
        reply.handle,
        reply.revision,
        HIT_MASK_OSNAP_PANEL,
        10.0,
        270.0,
    );
    assert_eq!(h0.kind, HIT_OSNAP_ROW);
    assert_eq!(h0.index, 0);
    assert_eq!(h0.rect, items[1].rect);
    let h_above = hit_snap(
        reply.handle,
        reply.revision,
        HIT_MASK_OSNAP_PANEL,
        10.0,
        290.0,
    );
    assert_eq!(h_above.kind, HIT_NONE);
    let h1 = hit_snap(
        reply.handle,
        reply.revision,
        HIT_MASK_OSNAP_PANEL,
        10.0,
        269.99,
    );
    assert_eq!(h1.kind, HIT_OSNAP_ROW);
    assert_eq!(h1.index, 1);
    assert_eq!(h1.rect, items[2].rect);
    let h_right = hit_snap(
        reply.handle,
        reply.revision,
        HIT_MASK_OSNAP_PANEL,
        117.0,
        275.0,
    );
    assert_eq!(h_right.kind, HIT_NONE);

    destroy_snap(reply.handle);
}

#[test]
fn stale_revision_and_closed_handle_fail_closed() {
    let req = ViewportChromeRequest {
        op: OP_CREATE,
        flags: REQ_HAS_TITLE,
        region_h: 400.0,
        text_w: 60.0,
        text_h: 12.0,
        label_pad: 16.0,
        chip_pad_x: 10.0,
        chip_pad_y: 6.0,
        arrow_w: 20.0,
        arrow_half: 4.0,
        arrow_h: 4.0,
        ..Default::default()
    };
    let r1 = create_snap(&req, &[], &[]);
    assert_eq!(r1.revision, 1);

    let pub_req = ViewportChromeRequest {
        op: OP_PUBLISH,
        region_h: 500.0,
        ..req
    };
    let mut r2 = MaybeUninit::<ViewportChromeReply>::uninit();
    let rc = unsafe {
        narwhal_ui_viewport_chrome_apply(
            r1.handle,
            &pub_req,
            size_of::<ViewportChromeRequest>(),
            ptr::null(),
            0,
            ptr::null(),
            0,
            r2.as_mut_ptr(),
            size_of::<ViewportChromeReply>(),
        )
    };
    assert_eq!(rc, 0);
    let r2 = unsafe { r2.assume_init() };
    assert_eq!(r2.handle, r1.handle);
    assert_eq!(r2.revision, 2);

    // Stale revision 1 rejected on read, hit, cycle_tab
    let mut total = 999usize;
    assert_eq!(
        unsafe { narwhal_ui_viewport_chrome_read(r1.handle, 1, 0, ptr::null_mut(), 0, &mut total) },
        2
    );
    assert_eq!(total, 999);
    let mut hit = ViewportChromeHit {
        kind: 77,
        ..Default::default()
    };
    assert_eq!(
        unsafe {
            narwhal_ui_viewport_chrome_hit(
                r1.handle,
                1,
                HIT_MASK_ALL,
                10.0,
                10.0,
                &mut hit,
                size_of::<ViewportChromeHit>(),
            )
        },
        2
    );
    assert_eq!(hit.kind, 77);
    let mut cycled = 123i64;
    assert_eq!(
        unsafe { narwhal_ui_viewport_chrome_cycle_tab(r1.handle, 1, 0, 1, &mut cycled) },
        2
    );
    assert_eq!(cycled, 123);

    destroy_snap(r1.handle);
    // Double destroy fails with 2
    let d_req = ViewportChromeRequest {
        op: OP_DESTROY,
        ..Default::default()
    };
    let mut out = ViewportChromeReply::default();
    assert_eq!(
        unsafe {
            narwhal_ui_viewport_chrome_apply(
                r1.handle,
                &d_req,
                size_of::<ViewportChromeRequest>(),
                ptr::null(),
                0,
                ptr::null(),
                0,
                &mut out,
                size_of::<ViewportChromeReply>(),
            )
        },
        2
    );
}

#[test]
fn ffi_maybe_uninit_short_overlap_and_sentinel_non_mutation() {
    // 1. STATUS_SHORT (3) on read preserves uncopied sentinel slots
    let req = ViewportChromeRequest {
        op: OP_CREATE,
        flags: REQ_HAS_TITLE | REQ_HAS_CORNER,
        region_w: 600.0,
        region_h: 400.0,
        text_w: 60.0,
        text_h: 12.0,
        label_pad: 16.0,
        chip_pad_x: 10.0,
        chip_pad_y: 6.0,
        arrow_w: 20.0,
        arrow_half: 4.0,
        arrow_h: 4.0,
        corner_size: 20.0,
        corner_inset: 6.0,
        ..Default::default()
    };
    let reply = create_snap(&req, &[], &[]);
    assert_eq!(reply.item_count, 4);

    let sentinel = ViewportChromeItem {
        kind: 0xDEAD_BEEF,
        flags: 0xCAFE_BABE,
        index: -777,
        rect: [1.5, 2.5, 3.5, 4.5],
        aux_rect: [5.5, 6.5, 7.5, 8.5],
    };
    let mut buf = [MaybeUninit::new(sentinel); 6];
    let mut total = MaybeUninit::<usize>::uninit();
    // Requesting capacity=6 when total=4 must return ERR_SHORT (3) and leave all slots untouched
    let rc_short = unsafe {
        narwhal_ui_viewport_chrome_read(
            reply.handle,
            reply.revision,
            0,
            buf.as_mut_ptr().cast(),
            6,
            total.as_mut_ptr(),
        )
    };
    assert_eq!(rc_short, 3);
    assert_eq!(unsafe { total.assume_init() }, 4);
    for slot in &buf {
        assert_eq!(unsafe { slot.assume_init() }, sentinel);
    }

    // 2. Overlap rejection on read (total overlaps output) leaves sentinel untouched
    let mut overlap_item = MaybeUninit::new(sentinel);
    let total_ptr = overlap_item.as_mut_ptr().cast::<usize>();
    let rc_overlap_read = unsafe {
        narwhal_ui_viewport_chrome_read(
            reply.handle,
            reply.revision,
            0,
            overlap_item.as_mut_ptr(),
            1,
            total_ptr,
        )
    };
    assert_eq!(rc_overlap_read, 1);
    assert_eq!(unsafe { overlap_item.assume_init() }, sentinel);

    // 3. Overlap rejection on apply (request overlaps output) leaves sentinel untouched
    #[repr(C, align(8))]
    struct OverlapBuf([u8; 512]);
    let mut raw = OverlapBuf([0xA5; 512]);
    let req_ptr = raw.0.as_ptr().cast::<ViewportChromeRequest>();
    let out_ptr = raw.0.as_mut_ptr().cast::<ViewportChromeReply>();
    let rc_overlap_apply = unsafe {
        narwhal_ui_viewport_chrome_apply(
            0,
            req_ptr,
            size_of::<ViewportChromeRequest>(),
            ptr::null(),
            0,
            ptr::null(),
            0,
            out_ptr,
            size_of::<ViewportChromeReply>(),
        )
    };
    assert_eq!(rc_overlap_apply, 1);
    assert!(raw.0.iter().all(|&b| b == 0xA5));

    // 4. Non-finite coordinates and invalid args rejected without mutating output sentinel
    let mut hit_sentinel = ViewportChromeHit {
        kind: 99,
        flags: 88,
        index: -55,
        item_index: 44,
        rect: [9.0, 8.0, 7.0, 6.0],
    };
    for &(x, y) in &[
        (f64::NAN, 10.0),
        (10.0, f64::INFINITY),
        (f64::NEG_INFINITY, 10.0),
    ] {
        let rc = unsafe {
            narwhal_ui_viewport_chrome_hit(
                reply.handle,
                reply.revision,
                HIT_MASK_ALL,
                x,
                y,
                &mut hit_sentinel,
                size_of::<ViewportChromeHit>(),
            )
        };
        assert_eq!(rc, 1);
        assert_eq!(hit_sentinel.kind, 99);
    }

    // 5. Rejects > MAX_TABS and > MAX_OSNAP_ROWS with status 3
    let too_many_tabs = vec![ViewportChromeTabInput::default(); MAX_TABS + 1];
    let tab_req = ViewportChromeRequest {
        op: OP_CREATE,
        flags: REQ_HAS_TAB_STRIP,
        tab_h: 18.0,
        ..Default::default()
    };
    let mut reply_sentinel = ViewportChromeReply {
        handle: 0x1234,
        ..Default::default()
    };
    assert_eq!(
        unsafe {
            narwhal_ui_viewport_chrome_apply(
                0,
                &tab_req,
                size_of::<ViewportChromeRequest>(),
                too_many_tabs.as_ptr(),
                too_many_tabs.len(),
                ptr::null(),
                0,
                &mut reply_sentinel,
                size_of::<ViewportChromeReply>(),
            )
        },
        3
    );
    assert_eq!(reply_sentinel.handle, 0x1234);

    let too_many_osnap = vec![ViewportChromeOsnapInput::default(); MAX_OSNAP_ROWS + 1];
    let osnap_req = ViewportChromeRequest {
        op: OP_CREATE,
        flags: REQ_HAS_OSNAP_PANEL,
        ..Default::default()
    };
    assert_eq!(
        unsafe {
            narwhal_ui_viewport_chrome_apply(
                0,
                &osnap_req,
                size_of::<ViewportChromeRequest>(),
                ptr::null(),
                0,
                too_many_osnap.as_ptr(),
                too_many_osnap.len(),
                &mut reply_sentinel,
                size_of::<ViewportChromeReply>(),
            )
        },
        3
    );
    assert_eq!(reply_sentinel.handle, 0x1234);

    // 6. Rejects conflicting explicit+computed flags (REQ_HAS_TITLE | REQ_EXPLICIT_TITLE_RECT)
    let bad_flags = ViewportChromeRequest {
        op: OP_CREATE,
        flags: REQ_HAS_TITLE | REQ_EXPLICIT_TITLE_RECT,
        ..Default::default()
    };
    assert_eq!(
        unsafe {
            narwhal_ui_viewport_chrome_apply(
                0,
                &bad_flags,
                size_of::<ViewportChromeRequest>(),
                ptr::null(),
                0,
                ptr::null(),
                0,
                &mut reply_sentinel,
                size_of::<ViewportChromeReply>(),
            )
        },
        1
    );
    assert_eq!(reply_sentinel.handle, 0x1234);

    // 7. Rejects explicit tab boxes with NaN
    let nan_tab = [ViewportChromeTabInput {
        explicit_x0: f64::NAN,
        explicit_x1: 10.0,
        ..Default::default()
    }];
    let bad_tab_req = ViewportChromeRequest {
        op: OP_CREATE,
        flags: REQ_EXPLICIT_TAB_BOXES,
        tab_h: 1.0,
        ..Default::default()
    };
    assert_eq!(
        unsafe {
            narwhal_ui_viewport_chrome_apply(
                0,
                &bad_tab_req,
                size_of::<ViewportChromeRequest>(),
                nan_tab.as_ptr(),
                1,
                ptr::null(),
                0,
                &mut reply_sentinel,
                size_of::<ViewportChromeReply>(),
            )
        },
        1
    );
    assert_eq!(reply_sentinel.handle, 0x1234);

    // 8. Rejects explicit osnap boxes with Inf
    let inf_osnap = [ViewportChromeOsnapInput {
        explicit_rect: [0.0, 0.0, f64::INFINITY, 10.0],
        ..Default::default()
    }];
    let bad_osnap_req = ViewportChromeRequest {
        op: OP_CREATE,
        flags: REQ_EXPLICIT_OSNAP_BOXES,
        ..Default::default()
    };
    assert_eq!(
        unsafe {
            narwhal_ui_viewport_chrome_apply(
                0,
                &bad_osnap_req,
                size_of::<ViewportChromeRequest>(),
                ptr::null(),
                0,
                inf_osnap.as_ptr(),
                1,
                &mut reply_sentinel,
                size_of::<ViewportChromeReply>(),
            )
        },
        1
    );
    assert_eq!(reply_sentinel.handle, 0x1234);

    destroy_snap(reply.handle);
}
