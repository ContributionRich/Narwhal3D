//! Independent unit, FFI safety, and pre-retirement golden parity tests for
//! the Layers panel (#374).

use crate::layers_panel::{
    casefold_str, cell_rect, click_action, column_dividers, column_x, filter_layer_indices,
    hit_column, hit_row, layers_layout, layers_scroll_hit, layers_scroll_layout, list_layout,
    name_column_width, press_step, rename_key_step, scroll_step, search_key_step, LayersCell,
    LayersDivider, LayersMetrics, ACTION_BEGIN_RENAME, ACTION_NONE, ACTION_OPEN_MENU,
    ACTION_PICK_COLOR, ACTION_SET_CURRENT, ACTION_TOGGLE_LOCKED, ACTION_TOGGLE_VISIBLE,
    KEY_ACTION_BACKSPACE, KEY_ACTION_BLUR, KEY_ACTION_CANCEL, KEY_ACTION_CLEAR_AND_BLUR,
    KEY_ACTION_COMMIT, KEY_ACTION_COMMIT_AND_NEW, KEY_ACTION_DELETE, KEY_ACTION_END,
    KEY_ACTION_HOME, KEY_ACTION_INSERT, KEY_ACTION_MOVE_LEFT, KEY_ACTION_MOVE_RIGHT,
    KEY_ACTION_NOOP_HANDLED, KEY_ACTION_SELECT_ALL, KEY_ACTION_UNHANDLED, KEY_BACK, KEY_CHAR,
    KEY_DELETE, KEY_END, KEY_ENTER, KEY_ESC, KEY_FLAG_REDRAW, KEY_FLAG_SELECT, KEY_HOME,
    KEY_INSERT, KEY_LEFT, KEY_OTHER, KEY_PASTE, KEY_RIGHT, KEY_SELECT_ALL, KEY_TAB,
    PRESS_FLAG_COMMIT_RENAME_FIRST,
};
use crate::layers_panel_ffi::{
    narwhal_ui_layers_panel_abi, narwhal_ui_layers_panel_filter, narwhal_ui_layers_panel_hit,
    narwhal_ui_layers_panel_interact, narwhal_ui_layers_panel_layout, LayersHitReply,
    LayersHitRequest, LayersInteractReply, LayersInteractRequest, LayersLayoutReply,
    LayersLayoutRequest, HIT_OP_BOX, HIT_OP_ROW_AND_COLUMN, HIT_OP_SCROLL, INTERACT_FLAG_ACTIVE,
    INTERACT_FLAG_SHIFT, INTERACT_OP_CLICK, INTERACT_OP_PRESS, INTERACT_OP_RENAME_KEY,
    INTERACT_OP_SCROLL_STEP, INTERACT_OP_SEARCH_KEY, LAYOUT_OP_SCROLL,
};
use serde_json::Value;
use std::path::PathBuf;

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
}

#[test]
fn abi_version_is_one() {
    assert_eq!(narwhal_ui_layers_panel_abi(), 1);
}

#[test]
fn independent_column_geometry_and_cells() {
    let m = LayersMetrics::default();
    assert_eq!(name_column_width(None, 6, &m), 108.0);
    assert_eq!(name_column_width(Some(208.0), 6, &m), 108.0);
    assert_eq!(name_column_width(Some(308.0), 6, &m), 208.0);
    assert_eq!(name_column_width(Some(100.0), 6, &m), 108.0);
    assert_eq!(
        column_dividers(6, None, &m),
        vec![108.0, 128.0, 148.0, 168.0, 188.0]
    );
    assert_eq!(
        column_dividers(6, Some(279.0), &m),
        vec![179.0, 199.0, 219.0, 239.0, 259.0]
    );
    assert_eq!(column_x(0, Some(208.0), 6, &m), (0.0, 108.0));
    assert_eq!(column_x(5, Some(208.0), 6, &m), (188.0, 208.0));

    let row = [72.0, 350.0, 280.0, 376.0];
    assert_eq!(cell_rect(row, 0, 6, &m), [72.0, 350.0, 180.0, 376.0]);
    assert_eq!(cell_rect(row, 5, 6, &m), [260.0, 350.0, 280.0, 376.0]);
    for col in 0..6 {
        let c = cell_rect(row, col as i64, 6, &m);
        let mid = (c[0] + c[2]) * 0.5;
        assert_eq!(hit_column(mid, row, 6, &m), Some(col));
    }
    assert_eq!(hit_column(row[0] + 500.0, row, 6, &m), None);
}

#[test]
fn independent_filter_case_unicode_and_nested_paths() {
    let names = [
        "Default",
        "Straße",
        "Überbau",
        "Ωmega",
        "Кириллица",
        "Building::Floor 01::Walls",
        "Building::Floor 02::Doors",
        "ﬁle",
    ];
    assert_eq!(
        filter_layer_indices(&names, ""),
        vec![0, 1, 2, 3, 4, 5, 6, 7]
    );
    assert_eq!(
        filter_layer_indices(&names, "  \t "),
        vec![0, 1, 2, 3, 4, 5, 6, 7]
    );
    assert_eq!(filter_layer_indices(&names, "STRASSE"), vec![1]);
    assert_eq!(filter_layer_indices(&names, "ÜBER"), vec![2]);
    assert_eq!(filter_layer_indices(&names, "ωMEGA"), vec![3]);
    assert_eq!(filter_layer_indices(&names, "КИРИЛЛИЦА"), vec![4]);
    assert_eq!(filter_layer_indices(&names, "floor 01"), vec![5]);
    assert_eq!(filter_layer_indices(&names, "BUILDING::"), vec![5, 6]);
    assert_eq!(filter_layer_indices(&names, "FILE"), vec![7]);
    assert_eq!(
        filter_layer_indices(&names, "nonexistent"),
        Vec::<u64>::new()
    );
    assert_eq!(casefold_str("STRAßE"), "strasse");
    assert_eq!(casefold_str("ς"), "σ");
}

/// Literal Python `str.casefold()` values (CPython 3.13, Unicode 15.1) for code points a
/// hand-picked exception list plus `to_lowercase` gets wrong.
#[test]
fn casefold_matches_full_default_case_folding() {
    // Greek iota-subscript expansions: U+1F80 -> U+1F00 U+03B9, U+1FBC -> U+03B1 U+03B9.
    assert_eq!(casefold_str("\u{1F80}"), "\u{1F00}\u{3B9}");
    assert_eq!(casefold_str("\u{1FBC}"), "\u{3B1}\u{3B9}");
    // Combining ypogegrammeni folds to iota.
    assert_eq!(casefold_str("\u{345}"), "\u{3B9}");
    // Cherokee folds to the UPPERCASE block, the opposite of to_lowercase.
    assert_eq!(casefold_str("\u{AB70}"), "\u{13A0}");
    assert_eq!(casefold_str("\u{13A0}"), "\u{13A0}");
    assert_eq!(casefold_str("\u{1E9E}"), "ss");
    let names = ["\u{1F08}\u{345}LAYER", "\u{13A0}x"];
    assert_eq!(filter_layer_indices(&names, "\u{1F80}layer"), vec![0]);
    assert_eq!(filter_layer_indices(&names, "\u{AB70}X"), vec![1]);
}

#[test]
fn independent_rename_and_search_key_state_machines() {
    // Inactive state ignores all keys.
    assert_eq!(
        rename_key_step(false, KEY_ENTER, false).action,
        KEY_ACTION_UNHANDLED
    );
    assert_eq!(
        search_key_step(false, KEY_ENTER, false).action,
        KEY_ACTION_UNHANDLED
    );

    // Rename: Enter commits, Tab/Insert commits and creates new layer, Esc cancels.
    assert_eq!(
        rename_key_step(true, KEY_ENTER, false).action,
        KEY_ACTION_COMMIT
    );
    assert_eq!(
        rename_key_step(true, KEY_TAB, false).action,
        KEY_ACTION_COMMIT_AND_NEW
    );
    assert_eq!(
        rename_key_step(true, KEY_INSERT, false).action,
        KEY_ACTION_COMMIT_AND_NEW
    );
    assert_eq!(
        rename_key_step(true, KEY_ESC, false).action,
        KEY_ACTION_CANCEL
    );
    assert_eq!(
        rename_key_step(true, KEY_BACK, false).action,
        KEY_ACTION_BACKSPACE
    );
    assert_eq!(
        rename_key_step(true, KEY_DELETE, false).action,
        KEY_ACTION_DELETE
    );
    assert_eq!(
        rename_key_step(true, KEY_SELECT_ALL, false).action,
        KEY_ACTION_SELECT_ALL
    );
    let left_sel = rename_key_step(true, KEY_LEFT, true);
    assert_eq!(left_sel.action, KEY_ACTION_MOVE_LEFT);
    assert_eq!(left_sel.flags, KEY_FLAG_SELECT | KEY_FLAG_REDRAW);
    assert_eq!(
        rename_key_step(true, KEY_RIGHT, false).action,
        KEY_ACTION_MOVE_RIGHT
    );
    assert_eq!(
        rename_key_step(true, KEY_HOME, true).action,
        KEY_ACTION_HOME
    );
    assert_eq!(rename_key_step(true, KEY_END, false).action, KEY_ACTION_END);
    assert_eq!(
        rename_key_step(true, KEY_CHAR, false).action,
        KEY_ACTION_INSERT
    );
    assert_eq!(
        rename_key_step(true, KEY_PASTE, false).action,
        KEY_ACTION_INSERT
    );
    assert_eq!(
        rename_key_step(true, KEY_OTHER, false).action,
        KEY_ACTION_NOOP_HANDLED
    );

    // Search: Enter blurs keeping filter, Esc clears and blurs.
    assert_eq!(
        search_key_step(true, KEY_ENTER, false).action,
        KEY_ACTION_BLUR
    );
    assert_eq!(
        search_key_step(true, KEY_ESC, false).action,
        KEY_ACTION_CLEAR_AND_BLUR
    );
    assert_eq!(
        search_key_step(true, KEY_CHAR, false).action,
        KEY_ACTION_INSERT
    );
    assert_eq!(
        search_key_step(true, KEY_PASTE, false).action,
        KEY_ACTION_INSERT
    );
}

#[test]
fn independent_press_double_click_and_column_dispatch() {
    assert_eq!(click_action(0, 0, 3, 6), ACTION_SET_CURRENT);
    assert_eq!(click_action(0, 1, 3, 6), ACTION_SET_CURRENT);
    assert_eq!(click_action(0, 2, 3, 6), ACTION_PICK_COLOR);
    assert_eq!(click_action(0, 3, 3, 6), ACTION_TOGGLE_VISIBLE);
    assert_eq!(click_action(0, 4, 3, 6), ACTION_TOGGLE_LOCKED);
    assert_eq!(click_action(0, 5, 3, 6), ACTION_OPEN_MENU);
    assert_eq!(click_action(3, 0, 3, 6), ACTION_NONE);
    assert_eq!(click_action(0, 6, 3, 6), ACTION_NONE);

    // First click on Name sets current and records timestamp/row.
    let p1 = press_step(1, 0, 3, 6, 10.0, 0.0, -1, 0.4, false);
    assert_eq!(p1.action, ACTION_SET_CURRENT);
    assert_eq!(p1.flags, 0);
    assert_eq!(p1.new_last_click_time, 10.0);
    assert_eq!(p1.new_last_click_row, 1);

    // Second click within double_click_seconds starts in-place rename and clears click memory.
    let p2 = press_step(
        1,
        0,
        3,
        6,
        10.25,
        p1.new_last_click_time,
        p1.new_last_click_row,
        0.4,
        false,
    );
    assert_eq!(p2.action, ACTION_BEGIN_RENAME);
    assert_eq!(p2.new_last_click_time, 0.0);
    assert_eq!(p2.new_last_click_row, -1);

    // Clicking while editing sets COMMIT_RENAME_FIRST flag.
    let p3 = press_step(0, 3, 3, 6, 11.0, 0.0, -1, 0.4, true);
    assert_eq!(p3.action, ACTION_TOGGLE_VISIBLE);
    assert_eq!(p3.flags, PRESS_FLAG_COMMIT_RENAME_FIRST);
    assert_eq!(p3.new_last_click_row, -1);

    // Scroll step clamps to [0, max_offset].
    assert_eq!(scroll_step(10.0, 52.0, 1.0, 26.0), 52.0);
    assert_eq!(scroll_step(10.0, 52.0, -1.0, 26.0), 0.0);
    assert_eq!(scroll_step(0.0, 200.0, 1.0, 26.0), 78.0);
}

#[test]
fn golden_parity_matches_pre_retirement_python_fixture() {
    let raw = std::fs::read(data_dir().join("layers_panel_golden.json")).expect("read golden json");
    let prov_raw = std::fs::read(data_dir().join("layers_panel_golden.provenance.json"))
        .expect("read provenance json");
    let prov: Value = serde_json::from_slice(&prov_raw).expect("parse provenance");
    assert_eq!(
        prov["fixture_bytes"].as_u64().expect("fixture_bytes") as usize,
        raw.len()
    );

    let golden: Value = serde_json::from_slice(&raw).expect("parse golden json");
    let m = LayersMetrics::default();

    // 1. Filter parity
    for case in golden["filter_cases"].as_array().expect("filter_cases") {
        let names: Vec<&str> = case["names"]
            .as_array()
            .expect("names")
            .iter()
            .map(|v| v.as_str().expect("str"))
            .collect();
        let query = case["query"].as_str().expect("query");
        let expected: Vec<u64> = case["expected"]
            .as_array()
            .expect("expected")
            .iter()
            .map(|v| v.as_u64().expect("u64"))
            .collect();
        let got = filter_layer_indices(&names, query);
        assert_eq!(got, expected, "filter case {}", case["label"]);
    }

    // 2. Column geometry parity
    for case in golden["column_cases"].as_array().expect("column_cases") {
        let width = case["width"].as_f64();
        let count = case["count"].as_u64().expect("count") as usize;
        assert_eq!(
            name_column_width(width, count, &m),
            case["name_w"].as_f64().expect("name_w")
        );
        let expected_divs: Vec<f64> = case["dividers"]
            .as_array()
            .expect("dividers")
            .iter()
            .map(|v| v.as_f64().expect("f64"))
            .collect();
        assert_eq!(column_dividers(count, width, &m), expected_divs);
    }

    // 3. list_layout & layers_layout parity
    for case in golden["layout_cases"].as_array().expect("layout_cases") {
        let b = case["body"].as_array().expect("body");
        let body = [
            b[0].as_f64().expect("0"),
            b[1].as_f64().expect("1"),
            b[2].as_f64().expect("2"),
            b[3].as_f64().expect("3"),
        ];
        let n_rows = case["n_rows"].as_i64().expect("n_rows");
        let out = if case["kind"].as_str() == Some("list") {
            list_layout(body, n_rows, &m)
        } else {
            layers_layout(body, n_rows, &m)
        };
        let res = &case["result"];
        let exp_header: Vec<f64> = res["header"]
            .as_array()
            .expect("header")
            .iter()
            .map(|v| v.as_f64().expect("f"))
            .collect();
        assert_eq!(out.header.to_vec(), exp_header);
        let exp_rows = res["rows"].as_array().expect("rows");
        assert_eq!(out.cells.len(), exp_rows.len());
        for (got_r, exp_r) in out.cells.iter().zip(exp_rows.iter()) {
            let er: Vec<f64> = exp_r
                .as_array()
                .expect("row")
                .iter()
                .map(|v| v.as_f64().expect("f"))
                .collect();
            assert_eq!(got_r.rect.to_vec(), er);
        }
        if let Some(exp_s) = res["search"].as_array() {
            assert!(out.has_search);
            let es: Vec<f64> = exp_s.iter().map(|v| v.as_f64().expect("f")).collect();
            assert_eq!(out.search.to_vec(), es);
        } else {
            assert!(!out.has_search);
        }
    }

    // 4. layers_scroll_layout & layers_scroll_hit parity
    for case in golden["scroll_cases"].as_array().expect("scroll_cases") {
        let b = case["body"].as_array().expect("body");
        let body = [
            b[0].as_f64().expect("0"),
            b[1].as_f64().expect("1"),
            b[2].as_f64().expect("2"),
            b[3].as_f64().expect("3"),
        ];
        let indices: Vec<i64> = case["indices"]
            .as_array()
            .expect("indices")
            .iter()
            .map(|v| v.as_i64().expect("i64"))
            .collect();
        let offset_in = case["offset_in"].as_f64().expect("offset_in");
        let out = layers_scroll_layout(body, &indices, offset_in, &m).expect("scroll ok");
        assert_eq!(out.offset, case["offset"].as_f64().expect("offset"));
        assert_eq!(
            out.max_offset,
            case["max_offset"].as_f64().expect("max_offset")
        );
        assert_eq!(
            out.content_extent,
            case["content_extent"].as_f64().expect("content_extent")
        );
        assert_eq!(out.total, case["total"].as_u64().expect("total"));
        let exp_cells = case["cells"].as_array().expect("cells");
        assert_eq!(out.cells.len(), exp_cells.len());
        for (got_c, exp_c) in out.cells.iter().zip(exp_cells.iter()) {
            let a = exp_c.as_array().expect("cell");
            assert_eq!(got_c.index, a[0].as_i64().expect("idx"));
            assert_eq!(
                got_c.rect,
                [
                    a[1].as_f64().expect("x0"),
                    a[2].as_f64().expect("y0"),
                    a[3].as_f64().expect("x1"),
                    a[4].as_f64().expect("y1"),
                ]
            );
        }
        for h in case["hits"].as_array().expect("hits") {
            let x = h["x"].as_f64().expect("x");
            let y = h["y"].as_f64().expect("y");
            let got_h = layers_scroll_hit(x, y, &out.cells, &out.hit_cells, 6, &m);
            match h["hit"].as_array() {
                None => assert_eq!(got_h, None, "hit miss case {}", case["label"]),
                Some(pair) => assert_eq!(
                    got_h,
                    Some((
                        pair[0].as_i64().expect("idx"),
                        pair[1].as_u64().expect("col") as usize
                    )),
                    "hit case {}",
                    case["label"]
                ),
            }
        }
    }
}

#[test]
fn ffi_safety_and_roundtrip_contracts() {
    let m = LayersMetrics::default();
    let req = LayersLayoutRequest {
        op: LAYOUT_OP_SCROLL,
        flags: 0,
        body: [72.0, 10.0, 280.0, 150.0],
        offset: 13.0,
        width: 0.0,
        n_rows: 0,
        column_index: 0,
        metrics: m,
    };
    let indices = [2_i64, 7, 11, 19, 23];
    let mut reply = LayersLayoutReply::default();

    // Null / bad-size / NaN rejections.
    unsafe {
        assert_eq!(
            narwhal_ui_layers_panel_layout(
                std::ptr::null(),
                std::mem::size_of::<LayersLayoutRequest>(),
                indices.as_ptr(),
                indices.len(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut reply,
                std::mem::size_of::<LayersLayoutReply>(),
            ),
            1
        );
        assert_eq!(
            narwhal_ui_layers_panel_layout(
                &req,
                std::mem::size_of::<LayersLayoutRequest>() - 1,
                indices.as_ptr(),
                indices.len(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut reply,
                std::mem::size_of::<LayersLayoutReply>(),
            ),
            1
        );
        let mut bad_req = req;
        bad_req.metrics.row_h = 0.0;
        assert_eq!(
            narwhal_ui_layers_panel_layout(
                &bad_req,
                std::mem::size_of::<LayersLayoutRequest>(),
                indices.as_ptr(),
                indices.len(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut reply,
                std::mem::size_of::<LayersLayoutReply>(),
            ),
            1
        );

        // Sizing query succeeds.
        assert_eq!(
            narwhal_ui_layers_panel_layout(
                &req,
                std::mem::size_of::<LayersLayoutRequest>(),
                indices.as_ptr(),
                indices.len(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut reply,
                std::mem::size_of::<LayersLayoutReply>(),
            ),
            0
        );
        assert_eq!(reply.cell_count, 4);
        assert_eq!(reply.divider_count, 5);

        // Full layout read + overlap rejection.
        let mut cells = vec![LayersCell::default(); reply.cell_count as usize];
        let mut hit_cells = vec![LayersCell::default(); reply.cell_count as usize];
        let mut divs = vec![LayersDivider::default(); reply.divider_count as usize];
        assert_eq!(
            narwhal_ui_layers_panel_layout(
                &req,
                std::mem::size_of::<LayersLayoutRequest>(),
                indices.as_ptr(),
                indices.len(),
                cells.as_mut_ptr(),
                cells.as_mut_ptr(), // overlapping outputs rejected
                cells.len(),
                divs.as_mut_ptr(),
                divs.len(),
                &mut reply,
                std::mem::size_of::<LayersLayoutReply>(),
            ),
            1
        );
        assert_eq!(
            narwhal_ui_layers_panel_layout(
                &req,
                std::mem::size_of::<LayersLayoutRequest>(),
                indices.as_ptr(),
                indices.len(),
                cells.as_mut_ptr(),
                hit_cells.as_mut_ptr(),
                cells.len(),
                divs.as_mut_ptr(),
                divs.len(),
                &mut reply,
                std::mem::size_of::<LayersLayoutReply>(),
            ),
            0
        );

        // Hit-test via FFI.
        let hreq = LayersHitRequest {
            op: HIT_OP_SCROLL,
            flags: 0,
            x: 80.0,
            y: 80.0,
            box_rect: [0.0; 4],
            metrics: m,
        };
        let mut hrep = LayersHitReply::default();
        assert_eq!(
            narwhal_ui_layers_panel_hit(
                &hreq,
                std::mem::size_of::<LayersHitRequest>(),
                cells.as_ptr(),
                cells.len(),
                hit_cells.as_ptr(),
                hit_cells.len(),
                &mut hrep,
                std::mem::size_of::<LayersHitReply>(),
            ),
            0
        );
        assert_eq!(hrep.hit, 1);
        assert_eq!(hrep.row_index, 2);
        assert_eq!(hrep.column_index, 0);

        // Box hit-test and row+col hit-test via FFI.
        let box_req = LayersHitRequest {
            op: HIT_OP_BOX,
            flags: INTERACT_FLAG_ACTIVE,
            x: 100.0,
            y: 120.0,
            box_rect: [78.0, 118.0, 274.0, 144.0],
            metrics: m,
        };
        assert_eq!(
            narwhal_ui_layers_panel_hit(
                &box_req,
                std::mem::size_of::<LayersHitRequest>(),
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                &mut hrep,
                std::mem::size_of::<LayersHitReply>(),
            ),
            0
        );
        assert_eq!(hrep.hit, 1);

        let rc_req = LayersHitRequest {
            op: HIT_OP_ROW_AND_COLUMN,
            flags: 0,
            x: 80.0,
            y: 80.0,
            box_rect: [0.0; 4],
            metrics: m,
        };
        assert_eq!(
            narwhal_ui_layers_panel_hit(
                &rc_req,
                std::mem::size_of::<LayersHitRequest>(),
                hit_cells.as_ptr(),
                hit_cells.len(),
                std::ptr::null(),
                0,
                &mut hrep,
                std::mem::size_of::<LayersHitReply>(),
            ),
            0
        );
        assert_eq!(hrep.hit, 1);
        assert_eq!(hrep.row_index, 0);
        assert_eq!(hrep.column_index, 0);

        // Filter FFI sizing, short buffer, invalid UTF-8, and valid match.
        let names = b"DefaultStra\xc3\x9feWalls";
        let offsets = [0_u64, 7, 14, 19];
        let query = b"STRASSE";
        let mut count = 0usize;
        assert_eq!(
            narwhal_ui_layers_panel_filter(
                query.as_ptr(),
                query.len(),
                names.as_ptr(),
                names.len(),
                offsets.as_ptr(),
                3,
                std::ptr::null_mut(),
                0,
                &mut count,
            ),
            0
        );
        assert_eq!(count, 1);
        let mut out_idx = [0_u64; 1];
        assert_eq!(
            narwhal_ui_layers_panel_filter(
                query.as_ptr(),
                query.len(),
                names.as_ptr(),
                names.len(),
                offsets.as_ptr(),
                3,
                out_idx.as_mut_ptr(),
                1,
                &mut count,
            ),
            0
        );
        assert_eq!(out_idx, [1]);

        let bad_utf8 = [0xff_u8, 0xfe];
        assert_eq!(
            narwhal_ui_layers_panel_filter(
                bad_utf8.as_ptr(),
                bad_utf8.len(),
                names.as_ptr(),
                names.len(),
                offsets.as_ptr(),
                3,
                out_idx.as_mut_ptr(),
                1,
                &mut count,
            ),
            1
        );

        // Interact FFI roundtrips.
        let ireq = LayersInteractRequest {
            op: INTERACT_OP_PRESS,
            flags: 0,
            row_index: 1,
            column_index: 0,
            row_count: 3,
            column_count: 6,
            key_kind: 0,
            reserved: 0,
            now: 10.2,
            last_click_time: 10.0,
            last_click_row: 1,
            double_click_seconds: 0.4,
            offset: 0.0,
            max_offset: 0.0,
            direction: 0.0,
            row_h: 26.0,
        };
        let mut irep = LayersInteractReply::default();
        assert_eq!(
            narwhal_ui_layers_panel_interact(
                &ireq,
                std::mem::size_of::<LayersInteractRequest>(),
                &mut irep,
                std::mem::size_of::<LayersInteractReply>(),
            ),
            0
        );
        assert_eq!(irep.action, ACTION_BEGIN_RENAME);

        let kreq = LayersInteractRequest {
            op: INTERACT_OP_RENAME_KEY,
            flags: INTERACT_FLAG_ACTIVE | INTERACT_FLAG_SHIFT,
            key_kind: KEY_LEFT,
            ..LayersInteractRequest::default()
        };
        assert_eq!(
            narwhal_ui_layers_panel_interact(
                &kreq,
                std::mem::size_of::<LayersInteractRequest>(),
                &mut irep,
                std::mem::size_of::<LayersInteractReply>(),
            ),
            0
        );
        assert_eq!(irep.action, KEY_ACTION_MOVE_LEFT);
        assert_eq!(irep.flags, KEY_FLAG_SELECT | KEY_FLAG_REDRAW);

        let sreq = LayersInteractRequest {
            op: INTERACT_OP_SEARCH_KEY,
            flags: INTERACT_FLAG_ACTIVE,
            key_kind: KEY_ESC,
            ..LayersInteractRequest::default()
        };
        assert_eq!(
            narwhal_ui_layers_panel_interact(
                &sreq,
                std::mem::size_of::<LayersInteractRequest>(),
                &mut irep,
                std::mem::size_of::<LayersInteractReply>(),
            ),
            0
        );
        assert_eq!(irep.action, KEY_ACTION_CLEAR_AND_BLUR);

        let screq = LayersInteractRequest {
            op: INTERACT_OP_SCROLL_STEP,
            offset: 0.0,
            max_offset: 100.0,
            direction: 1.0,
            row_h: 26.0,
            ..LayersInteractRequest::default()
        };
        assert_eq!(
            narwhal_ui_layers_panel_interact(
                &screq,
                std::mem::size_of::<LayersInteractRequest>(),
                &mut irep,
                std::mem::size_of::<LayersInteractReply>(),
            ),
            0
        );
        assert_eq!(irep.new_offset, 78.0);

        let creq = LayersInteractRequest {
            op: INTERACT_OP_CLICK,
            row_index: 0,
            column_index: 4,
            row_count: 2,
            column_count: 6,
            ..LayersInteractRequest::default()
        };
        assert_eq!(
            narwhal_ui_layers_panel_interact(
                &creq,
                std::mem::size_of::<LayersInteractRequest>(),
                &mut irep,
                std::mem::size_of::<LayersInteractReply>(),
            ),
            0
        );
        assert_eq!(irep.action, ACTION_TOGGLE_LOCKED);

        // Overflowing capacity with an overlapping pointer must fail closed with status 1
        // without mutating output memory.
        let mut sentinel_reply = LayersLayoutReply {
            total: 0xDEAD_BEEF,
            ..LayersLayoutReply::default()
        };
        assert_eq!(
            narwhal_ui_layers_panel_layout(
                &req,
                std::mem::size_of::<LayersLayoutRequest>(),
                indices.as_ptr(),
                indices.len(),
                cells.as_mut_ptr(),
                cells.as_mut_ptr(),
                usize::MAX,
                divs.as_mut_ptr(),
                divs.len(),
                &mut sentinel_reply,
                std::mem::size_of::<LayersLayoutReply>(),
            ),
            1
        );
        assert_eq!(sentinel_reply.total, 0xDEAD_BEEF);

        let mut sentinel_count: usize = 999;
        let mut sentinel_out = [0xBEEF_u64; 1];
        assert_eq!(
            narwhal_ui_layers_panel_filter(
                query.as_ptr(),
                query.len(),
                names.as_ptr(),
                names.len(),
                offsets.as_ptr(),
                3,
                sentinel_out.as_mut_ptr(),
                usize::MAX,
                &mut sentinel_count,
            ),
            1
        );
        assert_eq!(sentinel_count, 999);
        assert_eq!(sentinel_out, [0xBEEF_u64]);

        // Unknown flags bit in hit request must fail closed with status 1.
        let mut bad_hit_req = box_req;
        bad_hit_req.flags = 1 << 7;
        let mut sentinel_hit = LayersHitReply {
            hit: 77,
            ..LayersHitReply::default()
        };
        assert_eq!(
            narwhal_ui_layers_panel_hit(
                &bad_hit_req,
                std::mem::size_of::<LayersHitRequest>(),
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                &mut sentinel_hit,
                std::mem::size_of::<LayersHitReply>(),
            ),
            1
        );
        assert_eq!(sentinel_hit.hit, 77);
    }

    // Verify hit_row directly too.
    let rows = [
        LayersCell {
            index: 0,
            rect: [0.0, 26.0, 100.0, 52.0],
        },
        LayersCell {
            index: 1,
            rect: [0.0, 0.0, 100.0, 26.0],
        },
    ];
    assert_eq!(hit_row(50.0, 30.0, &rows), Some(0));
    assert_eq!(hit_row(50.0, 26.0, &rows), Some(0));
    assert_eq!(hit_row(50.0, 25.9, &rows), Some(1));
    assert_eq!(hit_row(100.0, 30.0, &rows), None);
}
