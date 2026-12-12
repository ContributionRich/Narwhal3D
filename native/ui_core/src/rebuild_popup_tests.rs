//! Unit, golden-parity, and C ABI safety tests for the Curve Rebuild popup (#376).

use crate::rebuild_popup::{
    classify_event, compute_layout, current_labels, fit_text, hit_test, normalize_counts,
    parse_count, scroll_for, Draft, EventRoute, HostAction, RebuildPopup, RebuildPopupError,
    DEGREE_MAX, DEGREE_MIN, DIALOG_W, FOCUS_ORDER, POINT_MAX, POINT_MIN,
};
use crate::rebuild_popup_ffi::{
    narwhal_ui_rebuild_popup_abi, narwhal_ui_rebuild_popup_call, narwhal_ui_rebuild_popup_create,
    narwhal_ui_rebuild_popup_destroy, OP_CARET_INDEX, OP_CLASSIFY_EVENT, OP_CURRENT_LABELS, OP_FIT,
    OP_GET_STATE, OP_HANDLE_KEY, OP_HANDLE_POINTER, OP_HIT, OP_LAYOUT, OP_NORMALIZE_COUNTS,
    OP_PARSE_COUNT, OP_POST_OK_RESULT, OP_SCROLL_FEEDBACK, OP_SCROLL_FOR, OP_SIGNATURE,
    OP_SYNC_STATE, STATUS_ERR_ARG, STATUS_ERR_HANDLE, STATUS_ERR_SHORT, STATUS_OK,
};
use serde_json::{json, Value};
use std::ffi::c_void;

fn linear_measure(text: &str, size: f64) -> Result<f64, RebuildPopupError> {
    Ok((text.chars().count() as f64) * size * 0.6)
}

unsafe extern "C" fn c_linear_measure(
    text_ptr: *const u8,
    text_len: usize,
    size_px: f64,
    _ctx: *mut c_void,
    width_out: *mut f64,
) -> u32 {
    if width_out.is_null() {
        return 1;
    }
    let text = if text_len == 0 {
        ""
    } else {
        if text_ptr.is_null() {
            return 1;
        }
        let bytes = std::slice::from_raw_parts(text_ptr, text_len);
        match std::str::from_utf8(bytes) {
            Ok(s) => s,
            Err(_) => return 1,
        }
    };
    *width_out = (text.chars().count() as f64) * size_px * 0.6;
    0
}

fn ffi_call_json(handle: u64, op: u32, input: &Value, with_measure: bool) -> (u32, Option<Value>) {
    let in_bytes = serde_json::to_vec(input).expect("serialize input");
    let mut required = 0usize;
    let cb = if with_measure {
        Some(c_linear_measure as _)
    } else {
        None
    };
    let status = unsafe {
        narwhal_ui_rebuild_popup_call(
            handle,
            op,
            in_bytes.as_ptr(),
            in_bytes.len(),
            cb,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            &mut required,
        )
    };
    if status != STATUS_ERR_SHORT && status != STATUS_OK {
        return (status, None);
    }
    let mut buf = vec![0u8; required];
    let mut actual = 0usize;
    let status2 = unsafe {
        narwhal_ui_rebuild_popup_call(
            handle,
            op,
            in_bytes.as_ptr(),
            in_bytes.len(),
            cb,
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len(),
            &mut actual,
        )
    };
    if status2 != STATUS_OK {
        return (status2, None);
    }
    assert_eq!(actual, required);
    let parsed: Value = serde_json::from_slice(&buf[..actual]).expect("parse output json");
    (status2, Some(parsed))
}

#[test]
fn parse_count_independent_contract() {
    let point_err = "Point count must be a whole number from 2 to 10000.";
    let deg_err = "Degree must be a whole number from 1 to 11.";

    assert_eq!(
        parse_count(Some("2"), POINT_MIN, POINT_MAX, "Point count"),
        Ok(2)
    );
    assert_eq!(
        parse_count(Some("10000"), POINT_MIN, POINT_MAX, "Point count"),
        Ok(10000)
    );
    assert_eq!(
        parse_count(Some("  42\t\n"), POINT_MIN, POINT_MAX, "Point count"),
        Ok(42)
    );
    for bad in [
        None,
        Some(""),
        Some("   "),
        Some("1"),
        Some("10001"),
        Some("1.5"),
        Some("-3"),
        Some("+7"),
        Some("1e2"),
        Some("abc"),
        Some("1 0"),
        Some("\u{0663}"),
        Some("99999999999999999999999999"),
    ] {
        assert_eq!(
            parse_count(bad, POINT_MIN, POINT_MAX, "Point count"),
            Err(point_err.to_string()),
            "input={bad:?}"
        );
    }
    assert_eq!(
        parse_count(Some("1"), DEGREE_MIN, DEGREE_MAX, "Degree"),
        Ok(1)
    );
    assert_eq!(
        parse_count(Some("11"), DEGREE_MIN, DEGREE_MAX, "Degree"),
        Ok(11)
    );
    assert_eq!(
        parse_count(Some("0"), DEGREE_MIN, DEGREE_MAX, "Degree"),
        Err(deg_err.to_string())
    );
    assert_eq!(
        parse_count(Some("12"), DEGREE_MIN, DEGREE_MAX, "Degree"),
        Err(deg_err.to_string())
    );
}

#[test]
fn normalize_counts_and_current_labels_contract() {
    assert_eq!(normalize_counts(5, 3, "PointCount"), (5, 3));
    assert_eq!(normalize_counts(5, 9, "Degree"), (10, 9));
    assert_eq!(normalize_counts(7, 9, "PointCount"), (7, 6));
    assert_eq!(normalize_counts(1, 3, "PointCount"), (2, 1));
    assert_eq!(normalize_counts(10, 20, "Degree"), (12, 11));

    assert_eq!(current_labels(None), (String::new(), String::new()));
    assert_eq!(current_labels(Some(&[])), (String::new(), String::new()));
    assert_eq!(
        current_labels(Some(&[(6, 3)])),
        ("Current: 6".to_string(), "Current: 3".to_string())
    );
    assert_eq!(
        current_labels(Some(&[(6, 3), (9, 3)])),
        ("Current: varies".to_string(), "Current: 3".to_string())
    );
    assert_eq!(
        current_labels(Some(&[(6, 3), (6, 2)])),
        ("Current: 6".to_string(), "Current: varies".to_string())
    );
}

#[test]
fn focus_walk_and_editing_state_machine() {
    let mut popup = RebuildPopup::new(Draft::default());
    assert_eq!(popup.focus, "point");

    // Shift+Tab from point -> close -> ok -> Tab -> close -> full ring wrap.
    let mut m = linear_measure;
    popup
        .handle_key(900.0, 640.0, 1.0, Some(&[(6, 3)]), "tab", "", true, &mut m)
        .expect("shift-tab");
    assert_eq!(popup.focus, "close");
    popup
        .handle_key(900.0, 640.0, 1.0, Some(&[(6, 3)]), "tab", "", true, &mut m)
        .expect("shift-tab");
    assert_eq!(popup.focus, "ok");
    popup
        .handle_key(900.0, 640.0, 1.0, Some(&[(6, 3)]), "tab", "", false, &mut m)
        .expect("tab");
    assert_eq!(popup.focus, "close");

    for _ in 0..FOCUS_ORDER.len() {
        popup
            .handle_key(900.0, 640.0, 1.0, Some(&[(6, 3)]), "tab", "", false, &mut m)
            .expect("tab ring");
    }
    assert_eq!(popup.focus, "close");

    // Down arrow moves forward to point and selects all.
    popup
        .handle_key(
            900.0,
            640.0,
            1.0,
            Some(&[(6, 3)]),
            "down",
            "",
            false,
            &mut m,
        )
        .expect("down");
    assert_eq!(popup.focus, "point");
    assert_eq!(popup.point_field.selection(), Some((0, 2)));

    // Type "5" then Tab -> point_count becomes 5, focus moves to degree.
    let actions = popup
        .handle_key(
            900.0,
            640.0,
            1.0,
            Some(&[(6, 3)]),
            "char",
            "5",
            false,
            &mut m,
        )
        .expect("char 5");
    assert!(actions.is_empty());
    let actions = popup
        .handle_key(900.0, 640.0, 1.0, Some(&[(6, 3)]), "tab", "", false, &mut m)
        .expect("tab commit");
    assert_eq!(popup.draft.point_count, 5);
    assert_eq!(popup.draft.degree, 3);
    assert_eq!(popup.focus, "degree");
    assert_eq!(
        actions,
        vec![HostAction::CountsChanged {
            last_set: "PointCount".to_string()
        }]
    );

    // Type "9" in degree then Tab -> point_count coupled up to 10.
    popup
        .handle_key(
            900.0,
            640.0,
            1.0,
            Some(&[(6, 3)]),
            "char",
            "9",
            false,
            &mut m,
        )
        .expect("char 9");
    let actions = popup
        .handle_key(900.0, 640.0, 1.0, Some(&[(6, 3)]), "tab", "", false, &mut m)
        .expect("tab degree");
    assert_eq!((popup.draft.point_count, popup.draft.degree), (10, 9));
    assert_eq!(popup.snapshot().point.text, "10");
    assert_eq!(
        actions,
        vec![HostAction::CountsChanged {
            last_set: "Degree".to_string()
        }]
    );

    // Toggle tangent clears preview.
    assert_eq!(popup.focus, "delete");
    popup
        .handle_key(900.0, 640.0, 1.0, Some(&[(6, 3)]), "tab", "", false, &mut m)
        .expect("to create");
    popup
        .handle_key(900.0, 640.0, 1.0, Some(&[(6, 3)]), "tab", "", false, &mut m)
        .expect("to tangent");
    assert_eq!(popup.focus, "tangent");
    let actions = popup
        .handle_key(
            900.0,
            640.0,
            1.0,
            Some(&[(6, 3)]),
            "space",
            " ",
            false,
            &mut m,
        )
        .expect("toggle tangent");
    assert!(popup.draft.preserve_tangents);
    assert_eq!(actions, vec![HostAction::ClearPreview]);

    // Invalid entry blocks OK.
    popup.focus = "point".to_string();
    popup
        .handle_key(
            900.0,
            640.0,
            1.0,
            Some(&[(6, 3)]),
            "select_all",
            "",
            false,
            &mut m,
        )
        .expect("select_all");
    popup
        .handle_key(
            900.0,
            640.0,
            1.0,
            Some(&[(6, 3)]),
            "char",
            "1.5",
            false,
            &mut m,
        )
        .expect("bad char");
    let actions = popup
        .handle_key(
            900.0,
            640.0,
            1.0,
            Some(&[(6, 3)]),
            "enter",
            "",
            false,
            &mut m,
        )
        .expect("enter bad");
    assert!(actions.is_empty());
    assert!(popup.field_error.is_some());
    assert_eq!(popup.draft.point_count, 10);

    // Focus OK and press Enter -> blocked by field_error.
    popup.focus = "ok".to_string();
    let actions = popup
        .handle_key(
            900.0,
            640.0,
            1.0,
            Some(&[(6, 3)]),
            "enter",
            "",
            false,
            &mut m,
        )
        .expect("ok blocked");
    assert!(actions.is_empty());

    // Esc cancels regardless of error.
    let actions = popup
        .handle_key(900.0, 640.0, 1.0, Some(&[(6, 3)]), "esc", "", false, &mut m)
        .expect("esc");
    assert_eq!(actions, vec![HostAction::ExecuteCancel]);
}

#[test]
fn golden_parity_against_pre_retirement_python() {
    let raw = include_str!("../tests/data/rebuild_popup_golden.json");
    let golden: Value = serde_json::from_str(raw).expect("valid golden json");

    // 1. focus_order
    let expected_focus: Vec<&str> = golden["focus_order"]
        .as_array()
        .expect("focus_order array")
        .iter()
        .map(|v| v.as_str().expect("str"))
        .collect();
    assert_eq!(expected_focus, FOCUS_ORDER);

    // 2. parse_count
    for case in golden["parse_count"].as_array().expect("parse_count") {
        let text = case["text"].as_str();
        let lo = case["lo"].as_i64().expect("lo");
        let hi = case["hi"].as_i64().expect("hi");
        let label = case["label"].as_str().expect("label");
        let got = parse_count(text, lo, hi, label);
        match (case["value"].as_i64(), case["error"].as_str()) {
            (Some(v), None) => assert_eq!(got, Ok(v)),
            (None, Some(e)) => assert_eq!(got, Err(e.to_string())),
            _ => panic!("malformed golden parse_count entry: {case}"),
        }
    }

    // 3. current_labels
    for case in golden["current_labels"].as_array().expect("current_labels") {
        let counts: Option<Vec<(i64, i64)>> = case["counts"].as_array().map(|arr| {
            arr.iter()
                .map(|pair| (pair[0].as_i64().unwrap(), pair[1].as_i64().unwrap()))
                .collect()
        });
        let (a, b) = current_labels(counts.as_deref());
        let expected = case["labels"].as_array().expect("labels");
        assert_eq!(a, expected[0].as_str().unwrap());
        assert_eq!(b, expected[1].as_str().unwrap());
    }

    // 4. coupling
    for case in golden["coupling"].as_array().expect("coupling") {
        let n = case["point_count"].as_i64().unwrap();
        let p = case["degree"].as_i64().unwrap();
        let last = case["last_set"].as_str().unwrap();
        let (on, op) = normalize_counts(n, p, last);
        assert_eq!(on, case["out_point_count"].as_i64().unwrap());
        assert_eq!(op, case["out_degree"].as_i64().unwrap());
    }

    // 5. fit
    let mut m = linear_measure;
    for case in golden["fit"].as_array().expect("fit") {
        let text = case["text"].as_str().unwrap();
        let width = case["width"].as_f64().unwrap();
        let size = case["size"].as_f64().unwrap();
        let expected = case["result"].as_str().unwrap();
        let got = fit_text(text, width, size, &mut m).expect("fit");
        assert_eq!(got, expected, "fit({text:?}, {width}, {size})");
    }

    // 6. layout + hit + scroll_for
    for case in golden["layout"].as_array().expect("layout") {
        let name = case["name"].as_str().unwrap();
        let inp = &case["input"];
        let out = &case["output"];
        let cur_arr = inp["current"].as_array().unwrap();
        let lay = compute_layout(
            inp["region_w"].as_f64().unwrap(),
            inp["region_h"].as_f64().unwrap(),
            inp["scale"].as_f64().unwrap(),
            inp["feedback_text"].as_str().unwrap(),
            inp["scroll"].as_f64().unwrap(),
            (cur_arr[0].as_str().unwrap(), cur_arr[1].as_str().unwrap()),
            &mut m,
        )
        .expect("compute_layout");
        assert!(
            (lay.dialog.w - out["dialog"]["w"].as_f64().unwrap()).abs() < 1e-9,
            "{name}"
        );
        assert!(
            (lay.dialog.h - out["dialog"]["h"].as_f64().unwrap()).abs() < 1e-9,
            "{name}"
        );
        assert!(
            (lay.body_h - out["body_h"].as_f64().unwrap()).abs() < 1e-9,
            "{name}"
        );
        assert!(
            (lay.content_h - out["content_h"].as_f64().unwrap()).abs() < 1e-9,
            "{name}"
        );
        assert!(
            (lay.max_scroll - out["max_scroll"].as_f64().unwrap()).abs() < 1e-9,
            "{name}"
        );
        assert!(
            (lay.scroll - out["scroll"].as_f64().unwrap()).abs() < 1e-9,
            "{name}"
        );
        let exp_fb: Vec<&str> = out["feedback"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(lay.feedback, exp_fb, "{name}");
        for (k, v) in out["rects"].as_object().unwrap() {
            let r = lay
                .rects
                .get(k)
                .unwrap_or_else(|| panic!("missing rect {k} in {name}"));
            assert!(
                (r.x - v["x"].as_f64().unwrap()).abs() < 1e-9,
                "{name}.{k}.x"
            );
            assert!(
                (r.y - v["y"].as_f64().unwrap()).abs() < 1e-9,
                "{name}.{k}.y"
            );
            assert!(
                (r.w - v["w"].as_f64().unwrap()).abs() < 1e-9,
                "{name}.{k}.w"
            );
            assert!(
                (r.h - v["h"].as_f64().unwrap()).abs() < 1e-9,
                "{name}.{k}.h"
            );
        }
        if let Some(hits) = case.get("hits").and_then(Value::as_array) {
            for h in hits {
                let got = hit_test(
                    &lay.targets,
                    lay.body,
                    lay.dialog,
                    h["x"].as_f64().unwrap(),
                    h["y"].as_f64().unwrap(),
                );
                assert_eq!(got, h["hit"].as_str().unwrap(), "hit {:?}", h["label"]);
            }
        }
        if let Some(exp_scr) = case.get("scroll_for_tangent").and_then(Value::as_f64) {
            let got = scroll_for(
                &lay.spans,
                lay.scroll,
                lay.body_h,
                lay.max_scroll,
                "tangent",
            )
            .expect("scroll_for tangent");
            assert!((got - exp_scr).abs() < 1e-9);
        }
        if let Some(exp_scr) = case.get("scroll_for_point").and_then(Value::as_f64) {
            let got = scroll_for(&lay.spans, lay.scroll, lay.body_h, lay.max_scroll, "point")
                .expect("scroll_for point");
            assert!((got - exp_scr).abs() < 1e-9);
        }
    }
}

#[test]
fn event_classification_contract() {
    assert_eq!(
        classify_event(false, false, "LEFTMOUSE", "RELEASE", false, false, ""),
        EventRoute::Passthrough
    );
    assert_eq!(
        classify_event(false, true, "LEFTMOUSE", "RELEASE", false, false, ""),
        EventRoute::ConsumeRelease
    );
    assert_eq!(
        classify_event(true, false, "TIMER", "NOTHING", false, false, ""),
        EventRoute::Passthrough
    );
    assert_eq!(
        classify_event(true, false, "LEFT_SHIFT", "PRESS", false, false, ""),
        EventRoute::Passthrough
    );
    assert_eq!(
        classify_event(true, false, "MOUSEMOVE", "NOTHING", false, false, ""),
        EventRoute::Mouse
    );
    assert_eq!(
        classify_event(true, false, "V", "PRESS", true, false, ""),
        EventRoute::Key {
            kind: "paste".to_string(),
            ch: String::new(),
            needs_clipboard: true,
        }
    );
}

#[test]
fn ffi_abi_and_safety_contract() {
    assert_eq!(narwhal_ui_rebuild_popup_abi(), 1);

    // Null handle_out rejected.
    assert_eq!(
        unsafe { narwhal_ui_rebuild_popup_create(std::ptr::null(), 0, std::ptr::null_mut()) },
        STATUS_ERR_ARG
    );
    // Destroy 0 or unknown handle -> ERR_HANDLE.
    assert_eq!(narwhal_ui_rebuild_popup_destroy(0), STATUS_ERR_HANDLE);
    assert_eq!(narwhal_ui_rebuild_popup_destroy(999_999), STATUS_ERR_HANDLE);

    // Pure ops via FFI.
    let (st, val) = ffi_call_json(
        0,
        OP_PARSE_COUNT,
        &json!({"text": " 12 ", "lo": 2, "hi": 10000, "label": "Point count"}),
        false,
    );
    assert_eq!(st, STATUS_OK);
    assert_eq!(val.unwrap()["value"], json!(12));

    let (st, val) = ffi_call_json(
        0,
        OP_CURRENT_LABELS,
        &json!({"counts": [[6, 3], [9, 3]]}),
        false,
    );
    assert_eq!(st, STATUS_OK);
    assert_eq!(
        val.unwrap()["labels"],
        json!(["Current: varies", "Current: 3"])
    );

    let (st, val) = ffi_call_json(
        0,
        OP_NORMALIZE_COUNTS,
        &json!({"point_count": 5, "degree": 9, "last_set": "Degree"}),
        false,
    );
    assert_eq!(st, STATUS_OK);
    assert_eq!(val.unwrap(), json!({"point_count": 10, "degree": 9}));

    let (st, val) = ffi_call_json(
        0,
        OP_LAYOUT,
        &json!({
            "region_w": 1280.0,
            "region_h": 900.0,
            "scale": 1.0,
            "feedback_text": "",
            "scroll": 0.0,
            "current": ["Current: 6", "Current: 3"]
        }),
        true,
    );
    assert_eq!(st, STATUS_OK);
    let lay = val.unwrap();
    assert!((lay["dialog"]["w"].as_f64().unwrap() - DIALOG_W).abs() < 1e-9);

    // Missing measure callback on OP_LAYOUT fails closed.
    let (st, _) = ffi_call_json(
        0,
        OP_LAYOUT,
        &json!({
            "region_w": 1280.0,
            "region_h": 900.0,
            "scale": 1.0,
            "feedback_text": "bad",
            "scroll": 0.0,
            "current": ["", ""]
        }),
        false,
    );
    assert_eq!(st, STATUS_ERR_ARG);

    // Invalid scale fails closed.
    let (st, _) = ffi_call_json(
        0,
        OP_LAYOUT,
        &json!({
            "region_w": 1280.0,
            "region_h": 900.0,
            "scale": 0.0,
            "feedback_text": "",
            "scroll": 0.0,
            "current": ["", ""]
        }),
        true,
    );
    assert_eq!(st, STATUS_ERR_ARG);

    // OP_HIT, OP_SCROLL_FOR, OP_FIT, OP_CLASSIFY_EVENT.
    let (st, hit_val) = ffi_call_json(
        0,
        OP_HIT,
        &json!({
            "targets": lay["targets"],
            "body": lay["body"],
            "dialog": lay["dialog"],
            "x": 3.0,
            "y": 3.0
        }),
        false,
    );
    assert_eq!(st, STATUS_OK);
    assert_eq!(hit_val.unwrap()["target"], json!("scrim"));

    let (st, scr_val) = ffi_call_json(
        0,
        OP_SCROLL_FOR,
        &json!({
            "spans": lay["spans"],
            "scroll": 0.0,
            "body_h": lay["body_h"],
            "max_scroll": lay["max_scroll"],
            "target": "point"
        }),
        false,
    );
    assert_eq!(st, STATUS_OK);
    assert_eq!(scr_val.unwrap()["scroll"], json!(0.0));

    let (st, fit_val) = ffi_call_json(
        0,
        OP_FIT,
        &json!({"text": "Rebuild", "width": 100.0, "size": 12.0}),
        true,
    );
    assert_eq!(st, STATUS_OK);
    assert_eq!(fit_val.unwrap()["text"], json!("Rebuild"));

    let (st, ev_val) = ffi_call_json(
        0,
        OP_CLASSIFY_EVENT,
        &json!({"is_open": true, "release_pending": false, "etype": "ESC", "value": "PRESS", "ctrl": false, "alt": false, "ascii": ""}),
        false,
    );
    assert_eq!(st, STATUS_OK);
    assert_eq!(ev_val.unwrap()["route"], json!("key"));

    // Stateful lifecycle + no-mutation-on-SHORT test.
    let init = serde_json::to_vec(&json!({
        "point_count": 10,
        "degree": 3,
        "delete_input": true,
        "current_layer": false,
        "preserve_tangents": false
    }))
    .unwrap();
    let mut handle = 0u64;
    assert_eq!(
        unsafe { narwhal_ui_rebuild_popup_create(init.as_ptr(), init.len(), &mut handle) },
        STATUS_OK
    );
    assert_ne!(handle, 0);

    // Call OP_HANDLE_KEY with a tiny buffer -> STATUS_ERR_SHORT and focus MUST remain "point".
    let key_in = serde_json::to_vec(&json!({
        "region_w": 900.0,
        "region_h": 640.0,
        "scale": 1.0,
        "counts": [[6, 3]],
        "kind": "tab",
        "ch": "",
        "shift": false
    }))
    .unwrap();
    let mut small = [0u8; 4];
    let mut needed = 0usize;
    let short_status = unsafe {
        narwhal_ui_rebuild_popup_call(
            handle,
            OP_HANDLE_KEY,
            key_in.as_ptr(),
            key_in.len(),
            Some(c_linear_measure),
            std::ptr::null_mut(),
            small.as_mut_ptr(),
            small.len(),
            &mut needed,
        )
    };
    assert_eq!(short_status, STATUS_ERR_SHORT);
    assert!(needed > small.len());
    let (st, state_val) = ffi_call_json(handle, OP_GET_STATE, &json!({}), false);
    assert_eq!(st, STATUS_OK);
    assert_eq!(
        state_val.unwrap()["focus"],
        json!("point"),
        "STATUS_ERR_SHORT must not mutate popup state"
    );

    // Overlapping input & output buffer rejected.
    let mut shared = key_in.clone();
    shared.resize(1024, 0);
    let mut req = 0usize;
    let overlap_status = unsafe {
        narwhal_ui_rebuild_popup_call(
            handle,
            OP_GET_STATE,
            shared.as_ptr(),
            2,
            None,
            std::ptr::null_mut(),
            shared.as_mut_ptr(),
            shared.len(),
            &mut req,
        )
    };
    assert_eq!(overlap_status, STATUS_ERR_ARG);

    // Exercise remaining stateful ops cleanly.
    let (st, _) = ffi_call_json(
        handle,
        OP_SYNC_STATE,
        &json!({"field_error": ["degree", "Degree must be a whole number from 1 to 11."]}),
        false,
    );
    assert_eq!(st, STATUS_OK);

    let (st, _) = ffi_call_json(
        handle,
        OP_SCROLL_FEEDBACK,
        &json!({"region_w": 420.0, "region_h": 240.0, "scale": 1.0, "counts": [[6, 3]]}),
        true,
    );
    assert_eq!(st, STATUS_OK);

    let (st, _) = ffi_call_json(
        handle,
        OP_HANDLE_POINTER,
        &json!({
            "region_w": 900.0,
            "region_h": 640.0,
            "scale": 1.0,
            "counts": [[6, 3]],
            "etype": "MOUSEMOVE",
            "value": "NOTHING",
            "x": 10.0,
            "y": 10.0,
            "shift": false
        }),
        true,
    );
    assert_eq!(st, STATUS_OK);

    let (st, _) = ffi_call_json(
        handle,
        OP_CARET_INDEX,
        &json!({"rid": "point", "box_x": 100.0, "scale": 1.0, "x": 109.0}),
        true,
    );
    assert_eq!(st, STATUS_OK);

    let (st, _) = ffi_call_json(
        handle,
        OP_POST_OK_RESULT,
        &json!({"finished": false, "window_cleared": false, "last_report": "bad curve"}),
        false,
    );
    assert_eq!(st, STATUS_OK);

    let (st, _) = ffi_call_json(
        handle,
        OP_SIGNATURE,
        &json!({"window_message": "Settings changed", "preview_len": 0}),
        false,
    );
    assert_eq!(st, STATUS_OK);

    assert_eq!(narwhal_ui_rebuild_popup_destroy(handle), STATUS_OK);
    assert_eq!(narwhal_ui_rebuild_popup_destroy(handle), STATUS_ERR_HANDLE);
}

#[test]
fn ffi_callback_reentrancy_fails_closed_without_deadlock() {
    use crate::rebuild_popup_ffi::STATUS_ERR_POISON;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct ReentrantCtx {
        handle: u64,
        call_status: AtomicU32,
        destroy_status: AtomicU32,
    }

    unsafe extern "C" fn reentrant_measure(
        text_ptr: *const u8,
        text_len: usize,
        size_px: f64,
        ctx: *mut c_void,
        width_out: *mut f64,
    ) -> u32 {
        let rc = &*(ctx as *const ReentrantCtx);
        let mut req = 0usize;
        let st_call = narwhal_ui_rebuild_popup_call(
            rc.handle,
            OP_GET_STATE,
            std::ptr::null(),
            0,
            None,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            &mut req,
        );
        rc.call_status.store(st_call, Ordering::SeqCst);
        let st_destroy = narwhal_ui_rebuild_popup_destroy(rc.handle);
        rc.destroy_status.store(st_destroy, Ordering::SeqCst);
        c_linear_measure(text_ptr, text_len, size_px, std::ptr::null_mut(), width_out)
    }

    let init = serde_json::to_vec(&json!({
        "point_count": 10,
        "degree": 3,
        "delete_input": true,
        "current_layer": false,
        "preserve_tangents": false
    }))
    .unwrap();
    let mut handle = 0u64;
    assert_eq!(
        unsafe { narwhal_ui_rebuild_popup_create(init.as_ptr(), init.len(), &mut handle) },
        STATUS_OK
    );

    // Trigger OP_CARET_INDEX which invokes measure_cb while `handle` is checked out.
    let mut ctx = ReentrantCtx {
        handle,
        call_status: AtomicU32::new(99),
        destroy_status: AtomicU32::new(99),
    };
    let payload = serde_json::to_vec(&json!({
        "rid": "point",
        "box_x": 100.0,
        "scale": 1.0,
        "x": 115.0
    }))
    .unwrap();
    let mut out = [0u8; 256];
    let mut req = 0usize;
    let status = unsafe {
        narwhal_ui_rebuild_popup_call(
            handle,
            OP_CARET_INDEX,
            payload.as_ptr(),
            payload.len(),
            Some(reentrant_measure),
            (&mut ctx as *mut ReentrantCtx).cast(),
            out.as_mut_ptr(),
            out.len(),
            &mut req,
        )
    };
    assert_eq!(status, STATUS_OK);
    assert_eq!(ctx.call_status.load(Ordering::SeqCst), STATUS_ERR_POISON);
    assert_eq!(ctx.destroy_status.load(Ordering::SeqCst), STATUS_ERR_POISON);

    // After the outer call completes, the handle is restored and usable again.
    let (st, state_val) = ffi_call_json(handle, OP_GET_STATE, &json!({}), false);
    assert_eq!(st, STATUS_OK);
    assert_eq!(state_val.unwrap()["draft"]["point_count"], json!(10));
    assert_eq!(narwhal_ui_rebuild_popup_destroy(handle), STATUS_OK);
}

fn ffi_call_raw_bytes(handle: u64, op: u32, in_bytes: &[u8], with_measure: bool) -> (u32, Vec<u8>) {
    let mut required = 0usize;
    let cb = if with_measure {
        Some(c_linear_measure as _)
    } else {
        None
    };
    let status = unsafe {
        narwhal_ui_rebuild_popup_call(
            handle,
            op,
            in_bytes.as_ptr(),
            in_bytes.len(),
            cb,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            &mut required,
        )
    };
    if status != STATUS_ERR_SHORT && status != STATUS_OK {
        return (status, Vec::new());
    }
    let mut buf = vec![0u8; required];
    let mut actual = 0usize;
    let status2 = unsafe {
        narwhal_ui_rebuild_popup_call(
            handle,
            op,
            in_bytes.as_ptr(),
            in_bytes.len(),
            cb,
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len(),
            &mut actual,
        )
    };
    if status2 != STATUS_OK {
        return (status2, Vec::new());
    }
    assert_eq!(actual, required);
    buf.truncate(actual);
    (status2, buf)
}

#[test]
fn ffi_scroll_for_last_option_scrolls_into_view_exact_roundtrip() {
    // Reproduces spike/test_rebuild_popup.py:198-207 across the JSON FFI boundary.
    // `serde_json` without `float_roundtrip` loses 1 ULP on `108.67500000000001`,
    // placing `tangent.y` at `68.99999999999999 < 69.0 = body.y`.
    for (w, h, target) in [
        (420.0, 240.0, "tangent"),
        (300.0, 200.0, "delete"),
        (300.0, 200.0, "create"),
        (640.0, 220.0, "create"),
    ] {
        let short_req = format!(
            r#"{{"region_w":{w},"region_h":{h},"scale":1.0,"feedback_text":"","scroll":0.0,"current":["",""]}}"#
        );
        let (st, short_bytes) = ffi_call_raw_bytes(0, OP_LAYOUT, short_req.as_bytes(), true);
        assert_eq!(st, STATUS_OK);
        let short: Value = serde_json::from_slice(&short_bytes).expect("parse short");
        assert!(short["max_scroll"].as_f64().unwrap() > 0.0);

        let sf_req = serde_json::to_vec(&json!({
            "spans": short["spans"],
            "scroll": short["scroll"],
            "body_h": short["body_h"],
            "max_scroll": short["max_scroll"],
            "target": target,
        }))
        .unwrap();
        let (st_sf, sf_bytes) = ffi_call_raw_bytes(0, OP_SCROLL_FOR, &sf_req, false);
        assert_eq!(st_sf, STATUS_OK);
        // Extract the exact decimal token produced by OP_SCROLL_FOR (just as Python's
        // json.loads -> json.dumps preserves the exact IEEE-754 decimal representation).
        let sf_str = std::str::from_utf8(&sf_bytes).expect("utf8");
        let scroll_token = sf_str
            .strip_prefix(r#"{"scroll":"#)
            .and_then(|s| s.strip_suffix('}'))
            .expect("scroll json object");

        let shown_req = format!(
            r#"{{"region_w":{w},"region_h":{h},"scale":1.0,"feedback_text":"","scroll":{scroll_token},"current":["",""]}}"#
        );
        let (st_shown, shown_bytes) = ffi_call_raw_bytes(0, OP_LAYOUT, shown_req.as_bytes(), true);
        assert_eq!(st_shown, STATUS_OK);
        let shown: Value = serde_json::from_slice(&shown_bytes).expect("parse shown");
        let body = &shown["body"];
        let t = &shown["targets"][target];
        let body_y = body["y"].as_f64().unwrap();
        let body_top = body_y + body["h"].as_f64().unwrap();
        let t_y = t["y"].as_f64().unwrap();
        let t_top = t_y + t["h"].as_f64().unwrap();
        assert!(
            body_y <= t_y && t_top <= body_top,
            "({w}x{h}) target={target} scroll={scroll_token}: body=[{body_y}, {body_top}] target=[{t_y}, {t_top}]"
        );
    }

    // Also verify keyboard focus stepping to the last option in a short viewport scrolls it into view.
    let mut popup = RebuildPopup::new(Draft::default());
    let mut m = linear_measure;
    // point -> degree -> delete -> create -> tangent (4 Tab steps).
    for _ in 0..4 {
        popup
            .handle_key(420.0, 240.0, 1.0, None, "tab", "", false, &mut m)
            .expect("tab to tangent");
    }
    assert_eq!(popup.focus, "tangent");
    let lay = compute_layout(420.0, 240.0, 1.0, "", popup.scroll, ("", ""), &mut m).unwrap();
    let t = lay.targets["tangent"];
    assert!(lay.body.y <= t.y && t.top() <= lay.body.top());
}

#[test]
fn surface_uv_state_is_typed_independent_and_bounded() {
    let draft = Draft {
        surface: Some(crate::rebuild_popup::SurfaceDraft {
            u: (4, 3),
            v: (10, 3),
        }),
        ..Default::default()
    };
    let mut popup = RebuildPopup::new(draft);
    assert_eq!(popup.focus, "point_u");
    let initial = popup.signature_json(None, 0);
    popup
        .surface_fields
        .get_mut("degree_u")
        .unwrap()
        .set_text(&[b'9' as u32]);
    let mut actions = Vec::new();
    assert!(popup.commit("degree_u", &mut actions));
    assert_eq!(popup.draft.surface.as_ref().unwrap().u, (10, 9));
    assert_eq!(popup.draft.surface.as_ref().unwrap().v, (10, 3));
    assert!(actions.contains(&HostAction::CountsChanged {
        last_set: "DegreeU".into()
    }));
    assert_ne!(popup.signature_json(None, 0), initial);
    popup
        .surface_fields
        .get_mut("point_v")
        .unwrap()
        .set_text(&[b'2' as u32]);
    assert!(popup.commit("point_v", &mut actions));
    assert_eq!(popup.draft.surface.as_ref().unwrap().v, (2, 1));
    assert_eq!(popup.draft.surface.as_ref().unwrap().u, (10, 9));
    popup.surface_fields.get_mut("point_v").unwrap().set_text(&[
        b'2' as u32,
        b'5' as u32,
        b'7' as u32,
    ]);
    assert!(!popup.commit("point_v", &mut actions));
    assert_eq!(popup.draft.surface.as_ref().unwrap().v, (2, 1));
    assert_eq!(popup.field_error.as_ref().unwrap().0, "point_v");
    let mut curve = RebuildPopup::new(Draft::default());
    assert!(curve.surface_fields.is_empty());
    assert!(!curve.commit("point_u", &mut actions));
    assert_eq!((curve.draft.point_count, curve.draft.degree), (10, 3));
}

#[test]
fn surface_uv_ffi_labels_layout_focus_and_curve_compatibility() {
    let (status, result) = ffi_call_json(
        0,
        OP_CURRENT_LABELS,
        &json!({"surface":true,"counts":[[10,3,12,4],[10,3,16,4]]}),
        false,
    );
    assert_eq!(status, STATUS_OK);
    assert_eq!(
        result.unwrap()["labels"],
        json!(["Current: 10", "Current: 3", "Current: varies", "Current: 4"])
    );
    let mut measure = linear_measure;
    let lay = crate::rebuild_popup::compute_layout_for_kind(
        700.0,
        800.0,
        1.0,
        "",
        0.0,
        ("", ""),
        true,
        &mut measure,
    )
    .unwrap();
    for rid in ["point_u", "degree_u", "point_v", "degree_v"] {
        let r = lay.targets[rid];
        assert_eq!(
            hit_test(
                &lay.targets,
                lay.body,
                lay.dialog,
                r.x + r.w / 2.0,
                r.y + r.h / 2.0
            ),
            rid
        );
    }
    assert!(lay.targets["point_u"].y > lay.targets["point_v"].y);
    assert!(!lay.targets.contains_key("tangent"));
    let draft = Draft {
        surface: Some(crate::rebuild_popup::SurfaceDraft {
            u: (10, 3),
            v: (12, 4),
        }),
        ..Default::default()
    };
    let mut popup = RebuildPopup::new(draft);
    for expected in [
        "degree_u", "point_v", "degree_v", "delete", "create", "cancel", "ok", "close", "point_u",
    ] {
        popup
            .handle_key(700.0, 800.0, 1.0, None, "tab", "", false, &mut measure)
            .unwrap();
        assert_eq!(popup.focus, expected);
    }
}
