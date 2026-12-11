use crate::library_panel::{
    path_stem, point_inside, AssetEntry, CategoryEntry, FormMode, LibraryPanelEngine,
    HOVER_MAX_FRAME, HOVER_TICK_INTERVAL_S, HOVER_TOOLTIP_DELAY_S,
};
use crate::library_panel_ffi::{
    narwhal_ui_library_panel_abi, narwhal_ui_library_panel_call, narwhal_ui_library_panel_create,
    narwhal_ui_library_panel_destroy, OP_BUILD_MENU, OP_CLOSE_FORM, OP_FORM_SUBMIT_PLAN,
    OP_GET_STATE, OP_GHOST_RECT, OP_HANDLE_EVENT, OP_HOVER_TICK, OP_OPEN_FORM, OP_PLAN_DRAW,
    OP_REGISTER_HITS, OP_RESET, OP_SET_CATEGORY, OP_SET_HOVER, OP_STOP_DRAG, STATUS_ERR_ARG,
    STATUS_ERR_HANDLE, STATUS_ERR_SHORT, STATUS_OK,
};
use serde_json::{json, Value};
use std::mem::MaybeUninit;

fn sample_categories() -> Vec<CategoryEntry> {
    vec![
        CategoryEntry {
            id: "uncategorized".to_string(),
            name: "Uncategorized".to_string(),
        },
        CategoryEntry {
            id: "cat_work".to_string(),
            name: "Workshop".to_string(),
        },
    ]
}

fn sample_assets() -> Vec<AssetEntry> {
    vec![AssetEntry {
        id: "asset_1".to_string(),
        name: "Reusable Curve".to_string(),
        category_id: "cat_work".to_string(),
        thumbnail: "/tmp/thumb1.png".to_string(),
    }]
}

fn sample_store_layout() -> Value {
    let hover_frames: Vec<Value> = (0..=9)
        .map(|i| {
            let w = (i as f64) / 9.0;
            json!({ "weight": w, "lift": 2.0 * w, "slide": 12.0 * (1.0 - w) })
        })
        .collect();
    json!({
        "scroll": 0.0,
        "hover_frames": hover_frames,
        "search": [10.0, 420.0, 250.0, 448.0],
        "category": [10.0, 384.0, 210.0, 412.0],
        "category_add": [216.0, 384.0, 250.0, 412.0],
        "overview": [10.0, 356.0, 250.0, 378.0],
        "grid": [8.0, 36.0, 252.0, 350.0],
        "footer": [8.0, 6.0, 252.0, 28.0],
        "editor": {
            "back": [8.0, 420.0, 34.0, 446.0],
            "title": [40.0, 420.0, 250.0, 446.0],
            "head": [0.0, 412.0, 260.0, 452.0],
            "cancel": [10.0, 14.0, 124.0, 44.0],
            "submit": [132.0, 14.0, 250.0, 44.0],
        },
        "tiles": [{
            "index": 0,
            "box": [12.0, 180.0, 128.0, 340.0],
            "art": [16.0, 214.0, 124.0, 336.0],
            "name": [16.0, 184.0, 100.0, 210.0],
            "more": [102.0, 184.0, 124.0, 210.0],
        }],
    })
}

fn call_json(handle: u64, op: u32, payload: &Value) -> Value {
    let input = serde_json::to_vec(payload).expect("serialize test payload");
    let mut required: usize = 0;
    let st = unsafe {
        narwhal_ui_library_panel_call(
            handle,
            op,
            input.as_ptr(),
            input.len(),
            std::ptr::null_mut(),
            0,
            &mut required,
        )
    };
    assert_eq!(st, STATUS_ERR_SHORT, "sizing probe should return ERR_SHORT");
    assert!(required > 0);
    let mut out = vec![0u8; required];
    let mut actual: usize = 0;
    let st2 = unsafe {
        narwhal_ui_library_panel_call(
            handle,
            op,
            input.as_ptr(),
            input.len(),
            out.as_mut_ptr(),
            out.len(),
            &mut actual,
        )
    };
    assert_eq!(st2, STATUS_OK);
    assert_eq!(actual, required);
    serde_json::from_slice(&out).expect("parse response json")
}

#[test]
fn point_inside_and_path_stem_edge_cases() {
    let r = [10.0, 20.0, 30.0, 40.0];
    assert!(point_inside(10.0, 20.0, r));
    assert!(point_inside(29.9, 39.9, r));
    assert!(!point_inside(30.0, 25.0, r));
    assert!(!point_inside(15.0, 40.0, r));
    assert!(!point_inside(9.9, 25.0, r));

    assert_eq!(path_stem("/a/b/widget.3dm"), "widget");
    assert_eq!(path_stem(r"C:\cad\assets\brace.narwhal"), "brace");
    assert_eq!(path_stem("no_extension"), "no_extension");
    assert_eq!(path_stem(".hidden"), ".hidden");
    assert_eq!(path_stem("/dir/archive.tar.gz"), "archive.tar");
}

#[test]
fn hover_animation_ramp_tooltip_delay_and_fade_out() {
    let mut eng = LibraryPanelEngine::new();
    let (redraw, start_timer) = eng.set_hover(
        Some("asset_1".to_string()),
        Some([10.0, 20.0, 100.0, 120.0]),
        Some([50.0, 60.0]),
        10.0,
    );
    assert!(redraw && start_timer);
    assert_eq!(eng.hover_states.get("asset_1"), Some(&0));
    assert!(!eng.tooltip_ready);

    // 9 ticks ramp smoothly from 0 -> 9 without flashing tooltip early
    for step in 1..=HOVER_MAX_FRAME {
        let now = 10.0 + (step as f64) * HOVER_TICK_INTERVAL_S;
        let res = eng.hover_tick(true, false, now);
        assert_eq!(res["changed"], json!(true));
        assert_eq!(res["hover_states"]["asset_1"], json!(step));
        assert_eq!(res["tooltip_ready"], json!(false));
        assert!(res["next_interval"].as_f64().is_some());
    }

    // At frame 9, before 0.55s delay, tooltip still not ready; interval clamped to remaining
    let res_wait = eng.hover_tick(true, false, 10.50);
    assert_eq!(res_wait["changed"], json!(false));
    assert_eq!(res_wait["tooltip_ready"], json!(false));
    let iv = res_wait["next_interval"].as_f64().unwrap();
    assert!((iv - HOVER_TICK_INTERVAL_S).abs() < 1e-9);

    // At 10.55s, tooltip becomes ready and timer stops (next_interval == None)
    let res_ready = eng.hover_tick(true, false, 10.0 + HOVER_TOOLTIP_DELAY_S);
    assert_eq!(res_ready["changed"], json!(true));
    assert_eq!(res_ready["tooltip_ready"], json!(true));
    assert!(res_ready["next_interval"].is_null());

    // Pointer leaves tile -> tooltip clears immediately and fades 9 -> 0
    eng.set_hover(None, None, Some([200.0, 200.0]), 11.0);
    assert!(!eng.tooltip_ready);
    for expected in (1..HOVER_MAX_FRAME).rev() {
        let res = eng.hover_tick(true, false, 11.1);
        assert_eq!(res["hover_states"]["asset_1"], json!(expected));
        assert!(res["next_interval"].as_f64().is_some());
    }
    // Final tick reaches 0 and removes entry, stopping timer
    let res_done = eng.hover_tick(true, false, 11.2);
    assert!(res_done["hover_states"].as_object().unwrap().is_empty());
    assert!(res_done["next_interval"].is_null());
}

#[test]
fn menu_builders_match_exact_labels_and_danger_flags() {
    let mut eng = LibraryPanelEngine::new();
    let cats = sample_categories();

    // Browse category menu includes "All assets"
    let m_cat = eng
        .build_menu("category", [100.0, 200.0], &cats, None, None, 1.0)
        .unwrap();
    assert_eq!(m_cat["title"], "Category");
    let rows = m_cat["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["label"], "All assets");
    assert_eq!(rows[1]["label"], "Uncategorized");
    assert_eq!(rows[2]["label"], "Workshop");

    // Header add menu
    let m_add = eng
        .build_menu("header_add", [100.0, 200.0], &cats, None, None, 1.0)
        .unwrap();
    assert_eq!(m_add["title"], "Add to Library");
    assert_eq!(m_add["rows"].as_array().unwrap().len(), 2);

    // Header manage menu without custom category -> 5 rows (no Rename/Delete)
    let m_mgr = eng
        .build_menu("header_manage", [100.0, 200.0], &cats, None, None, 1.0)
        .unwrap();
    assert_eq!(m_mgr["title"], "Library");
    assert_eq!(m_mgr["rows"].as_array().unwrap().len(), 5);

    // Header manage menu with custom category -> 7 rows, last is danger=true
    eng.set_category(Some("cat_work".to_string()), false, false, false);
    let m_mgr2 = eng
        .build_menu("header_manage", [100.0, 200.0], &cats, None, None, 1.0)
        .unwrap();
    let mgr_rows = m_mgr2["rows"].as_array().unwrap();
    assert_eq!(mgr_rows.len(), 7);
    assert_eq!(mgr_rows[5]["label"], "Rename category…");
    assert_eq!(mgr_rows[5]["danger"], false);
    assert_eq!(mgr_rows[6]["label"], "Delete category…");
    assert_eq!(mgr_rows[6]["danger"], true);

    // Asset menu -> 5 rows, last ("Remove from Library…") is danger=true
    let m_asset = eng
        .build_menu(
            "asset",
            [50.0, 60.0],
            &cats,
            Some("asset_1"),
            Some("Reusable Curve"),
            1.0,
        )
        .unwrap();
    assert_eq!(m_asset["title"], "Reusable Curve");
    let a_rows = m_asset["rows"].as_array().unwrap();
    assert_eq!(a_rows.len(), 5);
    assert_eq!(a_rows[3]["label"], "Refresh preview");
    assert_eq!(a_rows[4]["label"], "Remove from Library…");
    assert_eq!(a_rows[4]["danger"], true);
}

#[test]
fn form_nested_create_category_and_submit_plan() {
    let mut eng = LibraryPanelEngine::new();
    let cats = sample_categories();

    // Open capture form
    let f1 = eng.open_form(FormMode::Capture, None, None, None, None, &cats, 1.0);
    assert_eq!(f1["mode"], "capture");
    assert_eq!(f1["focus"], true);
    assert_eq!(f1["category"], "uncategorized");

    // In form mode, category_menu omits "All assets"
    let m_cat = eng
        .build_menu("category", [10.0, 10.0], &cats, None, None, 1.0)
        .unwrap();
    assert_eq!(m_cat["rows"].as_array().unwrap().len(), 2);

    // Open nested create_category -> preserves return_to
    let f2 = eng.open_form(FormMode::CreateCategory, None, None, None, None, &cats, 2.0);
    assert_eq!(f2["mode"], "create_category");
    assert_eq!(f2["has_return_to"], true);

    // Update category with update_return_to=true, then close_form returns to capture with new category
    eng.set_category(Some("cat_work".to_string()), false, false, true);
    let closed = eng.close_form();
    assert_eq!(closed["open"], true);
    assert_eq!(closed["mode"], "capture");
    assert_eq!(closed["category"], "cat_work");
    assert_eq!(closed["focus"], true);

    // Active command refuses capture submit
    let refused = eng.form_submit_plan("My Box", true);
    assert_eq!(refused["action"], "error");
    assert_eq!(
        refused["message"],
        "Finish the current command before adding assets"
    );

    // Normal submit returns capture plan
    let plan = eng.form_submit_plan("My Box", false);
    assert_eq!(plan["action"], "capture");
    assert_eq!(plan["category"], "cat_work");
    assert_eq!(plan["success_message"], "Saved to your library");
}

#[test]
fn draw_plan_and_event_routing_drag_drop_click_and_escape() {
    let mut eng = LibraryPanelEngine::new();
    let cats = sample_categories();
    let assets = sample_assets();
    let store_layout = sample_store_layout();

    let draw = eng
        .plan_draw(
            [0.0, 0.0, 260.0, 460.0],
            [0.0, 460.0, 260.0, 490.0],
            [1000.0, 100.0],
            1.0,
            true,
            false,
            "Ready",
            "",
            "",
            false,
            &cats,
            &assets,
            Some(&store_layout),
        )
        .unwrap();
    assert_eq!(draw["mode"], "browse");
    assert_eq!(draw["tiles"].as_array().unwrap().len(), 1);

    // Tile center in window space: region=(1000,100), box=(12,180,128,340) -> (1070, 360)
    let tile_x = 1070.0;
    let tile_y = 360.0;

    // 1. Click without moving past threshold -> insert_click
    let press = eng.handle_event(
        "LEFTMOUSE",
        "PRESS",
        tile_x,
        tile_y,
        false,
        false,
        false,
        "",
        true,
        false,
        false,
        true,
        1.0,
        5.0,
        &[],
    );
    assert_eq!(press["consumed"], true);
    assert_eq!(press["action"], "start_drag");
    assert_eq!(eng.ghost_rect(1000.0, 100.0)["visible"], false);

    let small_move = eng.handle_event(
        "MOUSEMOVE",
        "NOTHING",
        tile_x + 2.0,
        tile_y + 2.0,
        false,
        false,
        false,
        "",
        true,
        false,
        false,
        true,
        1.0,
        5.1,
        &[],
    );
    assert_eq!(small_move["drag_moved"], false);
    assert_eq!(eng.ghost_rect(1000.0, 100.0)["visible"], false);

    let release = eng.handle_event(
        "LEFTMOUSE",
        "RELEASE",
        tile_x + 2.0,
        tile_y + 2.0,
        false,
        false,
        false,
        "",
        true,
        false,
        false,
        true,
        1.0,
        5.2,
        &[],
    );
    assert_eq!(release["action"], "insert_click");
    assert_eq!(release["asset_id"], "asset_1");

    // 2. Drag past threshold into viewport -> ghost visible + insert_drop
    eng.handle_event(
        "LEFTMOUSE",
        "PRESS",
        tile_x,
        tile_y,
        false,
        false,
        false,
        "",
        true,
        false,
        false,
        true,
        1.0,
        6.0,
        &[],
    );
    let drag_move = eng.handle_event(
        "MOUSEMOVE",
        "NOTHING",
        400.0,
        300.0,
        false,
        false,
        false,
        "",
        true,
        false,
        false,
        true,
        1.0,
        6.1,
        &[],
    );
    assert_eq!(drag_move["drag_moved"], true);
    let ghost = eng.ghost_rect(100.0, 50.0);
    assert_eq!(ghost["visible"], true);
    assert_eq!(ghost["rect"], json!([312.0, 262.0, 388.0, 338.0]));

    let vps = [[100.0, 50.0, 900.0, 800.0]];
    let drop = eng.handle_event(
        "LEFTMOUSE",
        "RELEASE",
        400.0,
        300.0,
        false,
        false,
        false,
        "",
        true,
        false,
        false,
        true,
        1.0,
        6.2,
        &vps,
    );
    assert_eq!(drop["action"], "insert_drop");
    assert_eq!(drop["viewport_index"], 0);
    assert_eq!(drop["local_xy"], json!([300.0, 250.0]));

    // 3. Drag + ESC cancels cleanly
    eng.handle_event(
        "LEFTMOUSE",
        "PRESS",
        tile_x,
        tile_y,
        false,
        false,
        false,
        "",
        true,
        false,
        false,
        true,
        1.0,
        7.0,
        &[],
    );
    let esc = eng.handle_event(
        "ESC",
        "PRESS",
        tile_x,
        tile_y,
        false,
        false,
        false,
        "",
        true,
        false,
        false,
        true,
        1.0,
        7.1,
        &[],
    );
    assert_eq!(esc["action"], "drag_cancel");
    assert_eq!(esc["stop_drag_ghost"], true);
    assert!(eng.drag.is_none());
}

#[test]
fn event_routing_scroll_search_focus_and_right_click_menu() {
    let mut eng = LibraryPanelEngine::new();
    let cats = sample_categories();
    let assets = sample_assets();
    let store_layout = sample_store_layout();

    eng.plan_draw(
        [0.0, 0.0, 260.0, 460.0],
        [0.0, 460.0, 260.0, 490.0],
        [1000.0, 100.0],
        1.5,
        true,
        false,
        "Ready",
        "",
        "",
        false,
        &cats,
        &assets,
        Some(&store_layout),
    )
    .unwrap();

    // Wheel down scrolls by +65 * 1.5 = +97.5; wheel up clamps at 0.0
    let w1 = eng.handle_event(
        "WHEELDOWNMOUSE",
        "PRESS",
        1100.0,
        300.0,
        false,
        false,
        false,
        "",
        true,
        false,
        false,
        true,
        1.5,
        1.0,
        &[],
    );
    assert_eq!(w1["action"], "scroll");
    assert!((w1["scroll"].as_f64().unwrap() - 97.5).abs() < 1e-9);

    let w2 = eng.handle_event(
        "WHEELUPMOUSE",
        "PRESS",
        1100.0,
        300.0,
        false,
        false,
        false,
        "",
        true,
        false,
        false,
        true,
        1.5,
        1.1,
        &[],
    );
    assert!((w2["scroll"].as_f64().unwrap() - 0.0).abs() < 1e-9);

    // Click search box (region 1000,100 + [10,420,250,448] -> 1050, 530) -> focus=true
    let click_search = eng.handle_event(
        "LEFTMOUSE",
        "PRESS",
        1050.0,
        530.0,
        false,
        false,
        false,
        "",
        true,
        false,
        false,
        true,
        1.0,
        2.0,
        &[],
    );
    assert_eq!(click_search["focus"], true);

    // Type 'a' while focused -> edit_field insert + refresh_catalog
    let type_a = eng.handle_event(
        "A",
        "PRESS",
        1050.0,
        530.0,
        false,
        false,
        false,
        "a",
        true,
        false,
        false,
        true,
        1.0,
        2.1,
        &[],
    );
    assert_eq!(type_a["action"], "edit_field");
    assert_eq!(type_a["edit_op"], "insert");
    assert_eq!(type_a["edit_text"], "a");
    assert_eq!(type_a["refresh_catalog"], true);

    // Right-click on tile -> asset_menu
    let rclick = eng.handle_event(
        "RIGHTMOUSE",
        "PRESS",
        1070.0,
        360.0,
        false,
        false,
        false,
        "",
        true,
        false,
        false,
        true,
        1.0,
        2.2,
        &[],
    );
    assert_eq!(rclick["action"], "asset_menu");
    assert_eq!(rclick["asset_id"], "asset_1");
    assert_eq!(rclick["focus"], false);

    // Click outside panel -> not consumed
    let outside = eng.handle_event(
        "LEFTMOUSE",
        "PRESS",
        50.0,
        50.0,
        false,
        false,
        false,
        "",
        true,
        false,
        false,
        true,
        1.0,
        2.3,
        &[],
    );
    assert_eq!(outside["consumed"], false);
}

#[test]
fn ffi_contract_safety_and_round_trip() {
    assert_eq!(narwhal_ui_library_panel_abi(), 1);

    // Null handle_out rejected
    assert_eq!(
        unsafe { narwhal_ui_library_panel_create(std::ptr::null_mut()) },
        STATUS_ERR_ARG
    );

    // Create handle
    let mut handle_uninit = MaybeUninit::<u64>::uninit();
    assert_eq!(
        unsafe { narwhal_ui_library_panel_create(handle_uninit.as_mut_ptr()) },
        STATUS_OK
    );
    let handle = unsafe { handle_uninit.assume_init() };
    assert!(handle > 0);

    // Null required rejected
    assert_eq!(
        unsafe {
            narwhal_ui_library_panel_call(
                handle,
                OP_GET_STATE,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
            )
        },
        STATUS_ERR_ARG
    );

    // Overlapping input and output rejected
    let mut buf = [b'{', b'}', 0, 0, 0, 0, 0, 0];
    let mut req: usize = 0;
    assert_eq!(
        unsafe {
            narwhal_ui_library_panel_call(
                handle,
                OP_GET_STATE,
                buf.as_ptr(),
                2,
                buf.as_mut_ptr(),
                buf.len(),
                &mut req,
            )
        },
        STATUS_ERR_ARG
    );

    // Invalid op rejected
    assert_eq!(
        unsafe {
            narwhal_ui_library_panel_call(
                handle,
                999,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                &mut req,
            )
        },
        STATUS_ERR_ARG
    );

    // ERR_SHORT on mutating op leaves state completely untouched
    let set_hover_payload = serde_json::to_vec(&json!({
        "asset_id": "a1",
        "bounds": [0.0, 0.0, 10.0, 10.0],
        "point": [5.0, 5.0],
        "now": 1.0,
    }))
    .unwrap();
    let mut tiny = [0u8; 2];
    let st_short = unsafe {
        narwhal_ui_library_panel_call(
            handle,
            OP_SET_HOVER,
            set_hover_payload.as_ptr(),
            set_hover_payload.len(),
            tiny.as_mut_ptr(),
            tiny.len(),
            &mut req,
        )
    };
    assert_eq!(st_short, STATUS_ERR_SHORT);
    assert!(req > tiny.len());
    let state_after_short = call_json(handle, OP_GET_STATE, &json!({}));
    assert!(state_after_short["hover_asset_id"].is_null());

    // Round-trip mutating + read-only ops
    let h = call_json(
        handle,
        OP_SET_HOVER,
        &json!({
            "asset_id": "a1",
            "bounds": [0.0, 0.0, 10.0, 10.0],
            "point": [5.0, 5.0],
            "now": 1.0,
        }),
    );
    assert_eq!(h["hover_asset_id"], "a1");

    let tick = call_json(
        handle,
        OP_HOVER_TICK,
        &json!({ "active": true, "popup_open": false, "now": 1.02 }),
    );
    assert_eq!(tick["hover_states"]["a1"], 1);

    let f = call_json(
        handle,
        OP_OPEN_FORM,
        &json!({
            "mode": "import",
            "source": r"C:\models\bolt.3dm",
            "categories": [{ "id": "uncategorized", "name": "Uncategorized" }],
            "now": 2.0,
        }),
    );
    assert_eq!(f["initial_name"], "bolt");
    let sp = call_json(
        handle,
        OP_FORM_SUBMIT_PLAN,
        &json!({ "name": "bolt", "has_active_command": false }),
    );
    assert_eq!(sp["action"], "import");
    let _ = call_json(handle, OP_CLOSE_FORM, &json!({}));
    let _ = call_json(
        handle,
        OP_SET_CATEGORY,
        &json!({ "category": "cat_1", "for_form": false, "reset_scroll": true }),
    );
    let _ = call_json(
        handle,
        OP_BUILD_MENU,
        &json!({ "kind": "header_add", "anchor": [10.0, 20.0], "categories": [], "now": 3.0 }),
    );
    let _ = call_json(
        handle,
        OP_REGISTER_HITS,
        &json!({ "hits": [["retry", [1.0, 2.0, 3.0, 4.0]]] }),
    );
    let _ = call_json(
        handle,
        OP_PLAN_DRAW,
        &json!({
            "body": [0.0, 0.0, 260.0, 460.0],
            "panel_title": [0.0, 460.0, 260.0, 490.0],
            "region_xy": [0.0, 0.0],
            "scale": 1.0,
            "loaded": false,
        }),
    );
    let _ = call_json(
        handle,
        OP_HANDLE_EVENT,
        &json!({ "type": "MOUSEMOVE", "value": "NOTHING", "mouse_x": 5.0, "mouse_y": 5.0, "active": true }),
    );
    let _ = call_json(
        handle,
        OP_GHOST_RECT,
        &json!({ "region_x": 0.0, "region_y": 0.0 }),
    );
    let _ = call_json(handle, OP_STOP_DRAG, &json!({}));
    let _ = call_json(handle, OP_RESET, &json!({}));

    // Destroy & double-destroy
    assert_eq!(narwhal_ui_library_panel_destroy(handle), STATUS_OK);
    assert_eq!(narwhal_ui_library_panel_destroy(handle), STATUS_ERR_HANDLE);
    assert_eq!(narwhal_ui_library_panel_destroy(0), STATUS_ERR_HANDLE);
    assert_eq!(
        unsafe {
            narwhal_ui_library_panel_call(
                handle,
                OP_GET_STATE,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                &mut req,
            )
        },
        STATUS_ERR_HANDLE
    );
}

#[test]
fn tooltip_box_clears_immediately_on_hover_leave_tab_switch_and_drag_start() {
    let mut eng = LibraryPanelEngine::new();
    let cats = sample_categories();
    let assets = sample_assets();
    let store_layout = sample_store_layout();

    eng.plan_draw(
        [0.0, 0.0, 260.0, 460.0],
        [0.0, 460.0, 260.0, 490.0],
        [1000.0, 100.0],
        1.0,
        true,
        false,
        "Ready",
        "",
        "",
        false,
        &cats,
        &assets,
        Some(&store_layout),
    )
    .unwrap();

    // Helper: hover tile (1070, 360), settle tooltip, and populate tooltip_box
    let settle_tooltip = |e: &mut LibraryPanelEngine, t: f64| {
        e.handle_event(
            "MOUSEMOVE",
            "NOTHING",
            1070.0,
            360.0,
            false,
            false,
            false,
            "",
            true,
            false,
            false,
            true,
            1.0,
            t,
            &[],
        );
        e.hover_tick(true, false, t + HOVER_TOOLTIP_DELAY_S + 0.01);
        assert!(e.tooltip_ready);
        e.set_tooltip_box(Some([1010.0, 200.0, 1180.0, 260.0]));
        assert!(e.tooltip_box.is_some());
    };

    // 1. MOUSEMOVE off tile while still inside panel_box -> section 8 clears tooltip_box
    settle_tooltip(&mut eng, 10.0);
    let leave_inside = eng.handle_event(
        "MOUSEMOVE",
        "NOTHING",
        1200.0,
        150.0,
        false,
        false,
        false,
        "",
        true,
        false,
        false,
        true,
        1.0,
        11.0,
        &[],
    );
    assert!(leave_inside.get("tooltip_box").is_some());
    assert!(leave_inside["tooltip_box"].is_null());
    assert_eq!(leave_inside["tooltip_ready"], false);

    // 2. MOUSEMOVE off tile and outside panel_box -> section 6 clears tooltip_box
    settle_tooltip(&mut eng, 20.0);
    let leave_outside = eng.handle_event(
        "MOUSEMOVE",
        "NOTHING",
        50.0,
        50.0,
        false,
        false,
        false,
        "",
        true,
        false,
        false,
        true,
        1.0,
        21.0,
        &[],
    );
    assert!(leave_outside.get("tooltip_box").is_some());
    assert!(leave_outside["tooltip_box"].is_null());
    assert_eq!(leave_outside["tooltip_ready"], false);

    // 3. Tab switch (active=false) -> section 2 clears tooltip_box
    settle_tooltip(&mut eng, 30.0);
    let tab_switch = eng.handle_event(
        "MOUSEMOVE",
        "NOTHING",
        1070.0,
        360.0,
        false,
        false,
        false,
        "",
        false,
        false,
        false,
        true,
        1.0,
        31.0,
        &[],
    );
    assert!(tab_switch.get("tooltip_box").is_some());
    assert!(tab_switch["tooltip_box"].is_null());
    assert_eq!(tab_switch["tooltip_ready"], false);

    // 4. Drag start on tile -> section 10 clears tooltip_box
    settle_tooltip(&mut eng, 40.0);
    let drag_start = eng.handle_event(
        "LEFTMOUSE",
        "PRESS",
        1070.0,
        360.0,
        false,
        false,
        false,
        "",
        true,
        false,
        false,
        true,
        1.0,
        41.0,
        &[],
    );
    assert_eq!(drag_start["action"], "start_drag");
    assert!(drag_start.get("tooltip_box").is_some());
    assert!(drag_start["tooltip_box"].is_null());
    assert_eq!(drag_start["tooltip_ready"], false);
}
