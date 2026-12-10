//! Hand-derived unit tests, frozen parity fixture checks, and MaybeUninit FFI soundness tests (#370).

use crate::statusbar::{
    compact_coordinates, coordinate_placeholder, coordinate_text, decide_choose_tolerance,
    decide_choose_units, decide_click, decide_context_menu, decide_right_click, format_g,
    format_tolerance_readout, is_pane_active, layout_cells, lookup_pane, pane_width_chars,
    render_pane, resolve_layer_name, PaneKind, COORD_FIELD_WIDTH, PANES, STATUSBAR_UNIMPLEMENTED,
};
use crate::statusbar_ffi::{
    narwhal_ui_statusbar_abi, narwhal_ui_statusbar_eval, OP_CHOOSE_TOLERANCE, OP_CHOOSE_UNITS,
    OP_CLICK, OP_COMPACT_COORDS, OP_CONTEXT_MENU, OP_FORMAT_TOLERANCE, OP_LAYOUT_CELLS, OP_MODEL,
    OP_RENDER_PANE, OP_RESOLVE_LAYER, OP_RIGHT_CLICK, STATUS_BAD_ARG, STATUS_BAD_SCHEMA, STATUS_OK,
    STATUS_SHORT,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::mem::MaybeUninit;

fn default_unimpl() -> BTreeSet<String> {
    STATUSBAR_UNIMPLEMENTED
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

fn eval_json(op: u32, payload: &Value) -> Value {
    let bytes = serde_json::to_vec(payload).unwrap();
    let mut required = MaybeUninit::<usize>::uninit();
    let rc1 = unsafe {
        narwhal_ui_statusbar_eval(
            op,
            bytes.as_ptr(),
            bytes.len(),
            std::ptr::null_mut(),
            0,
            required.as_mut_ptr(),
        )
    };
    assert_eq!(rc1, STATUS_SHORT, "size query should return STATUS_SHORT");
    let needed = unsafe { required.assume_init() };
    assert!(needed > 0);

    let mut buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); needed];
    let mut req2 = MaybeUninit::<usize>::uninit();
    let rc2 = unsafe {
        narwhal_ui_statusbar_eval(
            op,
            bytes.as_ptr(),
            bytes.len(),
            buf.as_mut_ptr().cast::<u8>(),
            buf.len(),
            req2.as_mut_ptr(),
        )
    };
    assert_eq!(rc2, STATUS_OK);
    assert_eq!(unsafe { req2.assume_init() }, needed);
    let init_bytes: Vec<u8> = buf
        .into_iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    serde_json::from_slice(&init_bytes).unwrap()
}

#[test]
fn hand_derived_coordinate_and_compact_formatting() {
    assert_eq!(COORD_FIELD_WIDTH, 10);
    // Hand-derived: "x " (2) + 10-char left-aligned field + " y " (3) + 10-char + " z " (3) + 10-char = 38.
    assert_eq!(
        coordinate_placeholder(),
        "x -          y -          z -         "
    );
    assert_eq!(coordinate_placeholder().len(), 38);

    assert_eq!(
        coordinate_text(0.0, 0.0, 0.0),
        "x 0.000      y 0.000      z 0.000     "
    );
    assert_eq!(
        coordinate_text(25.075, -12.5, 0.0),
        "x 25.075     y -12.500    z 0.000     "
    );
    assert_eq!(
        coordinate_text(-12345.678, 987654.321, -0.001),
        "x -12345.678 y 987654.321 z -0.001    "
    );
    assert_eq!(coordinate_text(25.075, -12.5, 0.0).len(), 38);
    assert_eq!(coordinate_text(-12345.678, 987654.321, -0.001).len(), 38);

    // Compact coordinates (two spaces between axes, 3 decimals).
    assert_eq!(compact_coordinates(None), "x -  y -  z -");
    assert_eq!(
        compact_coordinates(Some((25.075, -12.5, 0.0))),
        "x 25.075  y -12.500  z 0.000"
    );
    assert_eq!(
        compact_coordinates(Some((-12345.678, 987654.321, -0.001))),
        "x -12345.678  y 987654.321  z -0.001"
    );
}

#[test]
fn hand_derived_panes_units_and_cplane_world_toggle() {
    assert_eq!(PANES.len(), 15);
    assert_eq!(pane_width_chars(lookup_pane("coordinates").unwrap()), 38);
    assert_eq!(pane_width_chars(lookup_pane("tolerance").unwrap()), 26);
    assert!(!lookup_pane("coordinates").unwrap().clickable);
    assert!(lookup_pane("units").unwrap().clickable);
    assert_eq!(lookup_pane("gumball").unwrap().kind, PaneKind::Alignment);

    // Render across three unit systems and CPlane/World toggle.
    for (unit, mode, coords, expected_coords) in [
        (
            "Millimeters",
            "CPlane",
            json!([-12.5, 25.075, -0.001]),
            "x -12.500    y 25.075     z -0.001    ",
        ),
        (
            "Inches",
            "World",
            json!([-12345.678, 987654.321, 0.0]),
            "x -12345.678 y 987654.321 z 0.000     ",
        ),
        (
            "Meters",
            "CPlane",
            Value::Null,
            "x -          y -          z -         ",
        ),
    ] {
        let state_val = json!({
            "cplane": mode,
            "coordinates": coords,
            "units": unit,
            "layer": "Default",
            "grid_snap": true,
            "ortho": false,
            "gumball": {"on": true, "alignment": "World"},
            "auto_cplane": {"on": false, "alignment": "View"},
            "tolerance": "Absolute Tolerance: 0.001",
        });
        let state = state_val.as_object().unwrap();
        assert_eq!(
            render_pane(lookup_pane("cplane").unwrap(), state).unwrap(),
            mode
        );
        assert_eq!(
            render_pane(lookup_pane("units").unwrap(), state).unwrap(),
            unit
        );
        assert_eq!(
            render_pane(lookup_pane("coordinates").unwrap(), state).unwrap(),
            expected_coords
        );
        assert_eq!(
            render_pane(lookup_pane("gumball").unwrap(), state).unwrap(),
            "Gumball (World)"
        );
        assert_eq!(
            render_pane(lookup_pane("auto_cplane").unwrap(), state).unwrap(),
            "Auto CPlane (View)"
        );
        assert!(is_pane_active(lookup_pane("grid_snap").unwrap(), state));
        assert!(!is_pane_active(lookup_pane("ortho").unwrap(), state));
        assert!(is_pane_active(lookup_pane("gumball").unwrap(), state));
        assert!(!is_pane_active(lookup_pane("auto_cplane").unwrap(), state));
        assert!(!is_pane_active(lookup_pane("units").unwrap(), state));
    }
}

#[test]
fn frozen_python_parity_fixture_matches_exactly() {
    let raw = include_str!("../tests/data/statusbar370_golden.json");
    let golden: Value = serde_json::from_str(raw).unwrap();

    let model = eval_json(OP_MODEL, &json!({}));
    assert_eq!(model["coord_field_width"], golden["coord_field_width"]);
    assert_eq!(model["alignments"], golden["alignments"]);
    assert_eq!(
        model["coordinate_placeholder"],
        golden["coordinate_placeholder"]
    );
    assert_eq!(model["panes"], golden["panes"]);

    for case in golden["compact_coordinates"].as_array().unwrap() {
        let out = eval_json(OP_COMPACT_COORDS, &json!({"coordinates": case["input"]}));
        assert_eq!(out["text"], case["output"]);
    }

    for case in golden["padded_coordinates"].as_array().unwrap() {
        let out = eval_json(
            OP_RENDER_PANE,
            &json!({"pane_id": "coordinates", "state": {"coordinates": case["input"]}}),
        );
        assert_eq!(out["text"], case["output"]);
    }

    for sc in golden["scenarios"].as_array().unwrap() {
        let state = &sc["state"];
        let rendered = sc["rendered"].as_object().unwrap();
        let active = sc["active"].as_object().unwrap();
        for (pid, want_text) in rendered {
            let out = eval_json(OP_RENDER_PANE, &json!({"pane_id": pid, "state": state}));
            assert_eq!(
                &out["text"], want_text,
                "scenario {} pane {} text mismatch",
                sc["name"], pid
            );
            assert_eq!(
                &out["active"], &active[pid],
                "scenario {} pane {} active mismatch",
                sc["name"], pid
            );
        }
    }
}

#[test]
fn click_and_right_click_decisions_cover_all_panes() {
    let unimpl = default_unimpl();
    // Passive readout returns none.
    assert_eq!(
        decide_click("coordinates", true, true, Some("Default"), &unimpl)["action"],
        "none"
    );
    // Clickable implemented panes.
    assert_eq!(
        decide_click("cplane", true, true, None, &unimpl)["action"],
        "toggle_cplane"
    );
    assert_eq!(
        decide_click("grid_snap", true, true, None, &unimpl)["action"],
        "toggle_grid_snap"
    );
    assert_eq!(
        decide_click("ortho", true, true, None, &unimpl)["action"],
        "toggle_ortho"
    );
    assert_eq!(
        decide_click("gumball", true, true, None, &unimpl)["action"],
        "toggle_gumball"
    );
    let units = decide_click("units", true, true, None, &unimpl);
    assert_eq!(units["action"], "call_menu");
    assert_eq!(units["menu_name"], "NARWHAL_MT_status_units");
    let tol = decide_click("tolerance", true, true, None, &unimpl);
    assert_eq!(tol["action"], "call_menu");
    assert_eq!(tol["menu_name"], "NARWHAL_MT_status_tolerance");

    // Osnap three branches.
    assert_eq!(
        decide_click("osnap", false, false, None, &unimpl)["message"],
        "Osnap: no viewport session"
    );
    let osnap_show = decide_click("osnap", true, false, None, &unimpl);
    assert_eq!(osnap_show["action"], "show_osnap_panel");
    assert_eq!(osnap_show["message"], "Osnap panel shown");
    assert_eq!(
        decide_click("osnap", true, true, None, &unimpl)["action"],
        "toggle_osnap_disabled"
    );

    // Layer readout click.
    assert_eq!(
        decide_click("layer", true, true, Some("Layer 01"), &unimpl)["message"],
        "Current layer: Layer 01 (the layer popup is not implemented yet)"
    );
    assert_eq!(
        decide_click("layer", true, true, None, &unimpl)["message"],
        "Current layer: none (the layer popup is not implemented yet)"
    );

    // Unimplemented panes.
    for pid in STATUSBAR_UNIMPLEMENTED {
        let res = decide_click(pid, true, true, None, &unimpl);
        assert_eq!(res["action"], "message");
        assert!(res["message"]
            .as_str()
            .unwrap()
            .ends_with(" is not implemented yet"));
    }

    // Unknown pane reports error naming valid ids.
    let bad = decide_click("nosuchpane", true, true, None, &unimpl);
    assert_eq!(bad["ok"], false);
    assert_eq!(bad["error"], "unknown_pane");
    assert!(bad["message"].as_str().unwrap().contains("grid_snap"));

    // Right-click decisions.
    assert_eq!(decide_right_click("coordinates")["action"], "none");
    let rc_gumball = decide_right_click("gumball");
    assert_eq!(rc_gumball["action"], "call_menu");
    assert_eq!(rc_gumball["menu_name"], "NARWHAL_MT_gumball");
    let rc_ortho = decide_right_click("ortho");
    assert_eq!(rc_ortho["action"], "message");
    assert_eq!(
        rc_ortho["message"],
        "the Ortho pane's right-click menu is not implemented yet"
    );

    // Context menu decisions.
    assert_eq!(
        decide_context_menu("gumball")["action"],
        "inline_gumball_menu"
    );
    assert_eq!(decide_context_menu("coordinates")["action"], "none");
    let cm_ortho = decide_context_menu("ortho");
    assert_eq!(cm_ortho["action"], "disabled_label");
    assert_eq!(cm_ortho["label"], "Ortho menu: not implemented yet");
}

#[test]
fn layer_resolution_units_tolerance_and_layout() {
    let layers = vec![
        "Default".to_string(),
        "Walls".to_string(),
        "Doors".to_string(),
    ];
    assert_eq!(resolve_layer_name(&[], &[]), None);
    assert_eq!(
        resolve_layer_name(&layers, &[]),
        Some("Default".to_string())
    );
    assert_eq!(
        resolve_layer_name(&layers, &[1, 1]),
        Some("Walls".to_string())
    );
    assert_eq!(
        resolve_layer_name(&layers, &[0, 2]),
        Some("varies".to_string())
    );
    assert_eq!(
        resolve_layer_name(&layers, &[99]),
        Some("Default".to_string())
    );

    // Units validation.
    assert_eq!(
        decide_choose_units("Furlongs", false, Some("Millimeters"))["message"],
        "Unknown document unit"
    );
    assert_eq!(
        decide_choose_units("Inches", true, Some("Millimeters"))["message"],
        "Finish or cancel the current command before changing document units"
    );
    assert_eq!(
        decide_choose_units("Millimeters", false, Some("Millimeters"))["action"],
        "none"
    );
    let u_ok = decide_choose_units("Inches", false, Some("Millimeters"));
    assert_eq!(u_ok["action"], "feed_units");
    assert_eq!(u_ok["unit"], "Inches");

    // Tolerance validation & formatting.
    assert_eq!(format_g(0.001, 6), "0.001");
    assert_eq!(format_g(0.0001, 6), "0.0001");
    assert_eq!(format_g(0.00001, 6), "1e-05");
    assert_eq!(format_g(1.0, 6), "1");
    assert_eq!(format_g(0.01, 12), "0.01");
    assert_eq!(format_g(1234567.0, 6), "1.23457e+06");

    assert_eq!(
        decide_choose_tolerance(Some(&json!(-0.01)), false)["message"],
        "Absolute tolerance must be a finite positive number"
    );
    assert_eq!(
        decide_choose_tolerance(Some(&json!("abc")), false)["message"],
        "Absolute tolerance must be a finite positive number"
    );
    assert_eq!(
        decide_choose_tolerance(Some(&json!(0.01)), true)["message"],
        "Finish or cancel the current command before changing tolerance"
    );
    let t_ok = decide_choose_tolerance(Some(&json!("0.001")), false);
    assert_eq!(t_ok["action"], "feed_tolerance");
    assert_eq!(t_ok["command_arg"], "AbsoluteTolerance=0.001");

    let fmt = format_tolerance_readout(0.001).unwrap();
    assert_eq!(fmt["readout"], "Absolute Tolerance: 0.001");
    assert_eq!(fmt["log"], "Absolute tolerance: 0.001");

    // Layout cells.
    let state = json!({"units": "Inches", "ortho": true, "coordinates": [1.0, -2.5, 0.0]});
    let cells = layout_cells(state.as_object().unwrap(), 242.0, 0.5, &default_unimpl()).unwrap();
    assert_eq!(cells.len(), 15);
    assert_eq!(cells[1]["id"], "coordinates");
    assert_eq!(cells[1]["widget"], "label");
    assert_eq!(cells[1]["text"], "x 1.000  y -2.500  z 0.000");
    assert_eq!(cells[1]["ui_units_x"], 242.0 / 20.0);
    assert_eq!(cells[1]["clip"], true);
    assert_eq!(cells[2]["id"], "units");
    assert_eq!(cells[2]["widget"], "menu");
    assert_eq!(cells[2]["menu_name"], "NARWHAL_MT_status_units");
    assert_eq!(cells[2]["text"], "Inches  \u{25be}");
    assert_eq!(cells[5]["id"], "ortho");
    assert_eq!(cells[5]["widget"], "operator");
    assert_eq!(cells[5]["depress"], true);
    assert_eq!(cells[5]["active"], true);
    assert_eq!(cells[6]["id"], "planar");
    assert_eq!(cells[6]["active"], false);
}

#[test]
fn ffi_soundness_maybe_uninit_short_ok_and_overlap_rejection() {
    assert_eq!(narwhal_ui_statusbar_abi(), 1);

    // 1. Undersized MaybeUninit buffer returns STATUS_SHORT and writes needed length.
    let payload = br#"{"coordinates":[1.0,2.0,-3.0]}"#;
    let mut small = [MaybeUninit::<u8>::uninit(); 4];
    let mut req = MaybeUninit::<usize>::uninit();
    let rc = unsafe {
        narwhal_ui_statusbar_eval(
            OP_COMPACT_COORDS,
            payload.as_ptr(),
            payload.len(),
            small.as_mut_ptr().cast::<u8>(),
            small.len(),
            req.as_mut_ptr(),
        )
    };
    assert_eq!(rc, STATUS_SHORT);
    let needed = unsafe { req.assume_init() };
    assert!(needed > 4);

    // 2. Exact-sized MaybeUninit buffer returns STATUS_OK.
    let mut exact: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); needed];
    let mut req2 = MaybeUninit::<usize>::uninit();
    let rc2 = unsafe {
        narwhal_ui_statusbar_eval(
            OP_COMPACT_COORDS,
            payload.as_ptr(),
            payload.len(),
            exact.as_mut_ptr().cast::<u8>(),
            exact.len(),
            req2.as_mut_ptr(),
        )
    };
    assert_eq!(rc2, STATUS_OK);
    assert_eq!(unsafe { req2.assume_init() }, needed);
    let out: Value = serde_json::from_slice(
        &exact
            .into_iter()
            .map(|b| unsafe { b.assume_init() })
            .collect::<Vec<u8>>(),
    )
    .unwrap();
    assert_eq!(out["text"], "x 1.000  y 2.000  z -3.000");

    // 3. Overlap rejection strictly BEFORE any reads or writes.
    // 3a. input overlaps output: sentinel in required must NOT be touched.
    let mut shared = vec![b'{', b'}', 0, 0, 0, 0, 0, 0];
    let mut req_sentinel: usize = 0xDEAD_BEEF;
    let rc_ov1 = unsafe {
        narwhal_ui_statusbar_eval(
            OP_MODEL,
            shared.as_ptr(),
            2,
            shared.as_mut_ptr().add(1),
            4,
            &mut req_sentinel,
        )
    };
    assert_eq!(rc_ov1, STATUS_BAD_ARG);
    assert_eq!(req_sentinel, 0xDEAD_BEEF);

    // 3b. output overlaps required: sentinel in required must NOT be touched.
    let mut req_box: usize = 0xCAFE_BABE;
    let rc_ov2 = unsafe {
        narwhal_ui_statusbar_eval(
            OP_MODEL,
            b"{}".as_ptr(),
            2,
            (&mut req_box as *mut usize).cast::<u8>(),
            std::mem::size_of::<usize>(),
            &mut req_box,
        )
    };
    assert_eq!(rc_ov2, STATUS_BAD_ARG);
    assert_eq!(req_box, 0xCAFE_BABE);

    // 3c. input overlaps required: sentinel in required must NOT be touched.
    let mut req_in: usize = 0x1234_5678;
    let rc_ov3 = unsafe {
        narwhal_ui_statusbar_eval(
            OP_MODEL,
            (&req_in as *const usize).cast::<u8>(),
            std::mem::size_of::<usize>(),
            std::ptr::null_mut(),
            0,
            &mut req_in,
        )
    };
    assert_eq!(rc_ov3, STATUS_BAD_ARG);
    assert_eq!(req_in, 0x1234_5678);

    // 4. Null required, unknown op, and invalid schema.
    assert_eq!(
        unsafe {
            narwhal_ui_statusbar_eval(
                OP_MODEL,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
            )
        },
        STATUS_BAD_ARG
    );
    let mut req_bad = 99usize;
    assert_eq!(
        unsafe {
            narwhal_ui_statusbar_eval(
                999,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                &mut req_bad,
            )
        },
        STATUS_BAD_ARG
    );
    assert_eq!(req_bad, 99);

    let mut req_schema = 0usize;
    assert_eq!(
        unsafe {
            narwhal_ui_statusbar_eval(
                OP_CLICK,
                b"not-json".as_ptr(),
                8,
                std::ptr::null_mut(),
                0,
                &mut req_schema,
            )
        },
        STATUS_BAD_SCHEMA
    );

    // Smoke-test remaining FFI ops through eval_json.
    assert_eq!(
        eval_json(
            OP_LAYOUT_CELLS,
            &json!({"state": {}, "coordinate_slot_w": 242.0, "units_per_char": 0.42})
        )["cells"]
            .as_array()
            .unwrap()
            .len(),
        15
    );
    assert_eq!(
        eval_json(OP_RIGHT_CLICK, &json!({"pane_id": "gumball"}))["menu_name"],
        "NARWHAL_MT_gumball"
    );
    assert_eq!(
        eval_json(OP_CONTEXT_MENU, &json!({"pane_id": "gumball"}))["action"],
        "inline_gumball_menu"
    );
    assert_eq!(
        eval_json(
            OP_RESOLVE_LAYER,
            &json!({"layer_names": ["Default", "A"], "selected_layer_indices": [1]})
        )["layer"],
        "A"
    );
    assert_eq!(
        eval_json(
            OP_CHOOSE_UNITS,
            &json!({"unit": "Meters", "has_active_command": false, "current_unit": "Millimeters"})
        )["action"],
        "feed_units"
    );
    assert_eq!(
        eval_json(
            OP_CHOOSE_TOLERANCE,
            &json!({"value": 0.01, "has_active_command": false})
        )["command_arg"],
        "AbsoluteTolerance=0.01"
    );
    assert_eq!(
        eval_json(OP_FORMAT_TOLERANCE, &json!({"value": 0.001}))["readout"],
        "Absolute Tolerance: 0.001"
    );
}
