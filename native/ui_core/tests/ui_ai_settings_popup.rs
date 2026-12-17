//! AI Settings Popup ABI 1 (A4): parity with the retired Python `ai_settings_popup`
//! layout, open list, hit test, list movement, Tab order and scroll policy, and
//! fail-closed input handling.

use narwhal_ui_core::ui_ai_settings_popup::{
    call, narwhal_ui_ai_settings_popup_abi, narwhal_ui_ai_settings_popup_call, OP_DROPDOWN,
    OP_ENSURE_VISIBLE, OP_FIELD_OFFSET, OP_HIT, OP_LAYOUT, OP_MENU_MOVE, OP_TAB, STATUS_ERR_ARG,
    STATUS_ERR_SHORT, STATUS_OK,
};
use serde_json::{json, Value};
use std::ffi::c_void;

fn golden() -> Value {
    let path = std::env::var("NARWHAL_AI_SETTINGS_POPUP_GOLDEN").unwrap_or_else(|_| {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/data/ai_settings_popup_golden.json"
        )
        .to_owned()
    });
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// The golden's fixed-pitch measure: `len * round(11 * scale) * 0.6`.
fn pitch(request: &Value) -> impl FnMut(&[u32]) -> Option<f64> {
    let size = (11.0 * request["scale"].as_f64().unwrap_or(1.0)).round_ties_even();
    move |part| Some(part.len() as f64 * size * 0.6)
}

fn run(op: u32, request: &Value) -> Value {
    call(op, request, &mut pitch(request)).unwrap_or_else(|| panic!("op {op} refused {request}"))
}

/// Bit-exact numbers (an integer equals its float), exact text and order.
fn same(a: &Value, b: &Value, what: &str) {
    match (a, b) {
        (Value::Array(x), Value::Array(y)) => {
            assert_eq!(x.len(), y.len(), "{what}: length");
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                same(p, q, &format!("{what}[{i}]"));
            }
        }
        (Value::Object(x), Value::Object(y)) => {
            assert_eq!(x.len(), y.len(), "{what}: keys");
            for (k, p) in x {
                same(p, &y[k], &format!("{what}.{k}"));
            }
        }
        (Value::Number(_), Value::Number(_)) => {
            let (p, q) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            assert_eq!(p.to_bits(), q.to_bits(), "{what}: {p} != {q}");
        }
        _ => assert_eq!(a, b, "{what}"),
    }
}

#[test]
fn layout_matches_retired_python() {
    let g = golden();
    let cases = g["layouts"].as_array().unwrap();
    assert!(cases.len() >= 50);
    for (i, case) in cases.iter().enumerate() {
        same(
            &run(OP_LAYOUT, &case["request"]),
            &case["layout"],
            &format!("layout {i}"),
        );
    }
}

#[test]
fn lists_tabs_and_scrolling_match_retired_python() {
    let g = golden();
    for (key, op) in [
        ("dropdowns", OP_DROPDOWN),
        ("menu_moves", OP_MENU_MOVE),
        ("tabs", OP_TAB),
        ("offsets", OP_FIELD_OFFSET),
        ("visible", OP_ENSURE_VISIBLE),
    ] {
        let cases = g[key].as_array().unwrap();
        assert!(!cases.is_empty(), "{key}");
        for (i, case) in cases.iter().enumerate() {
            same(&run(op, &case[0]), &case[1], &format!("{key} {i}"));
        }
    }
}

#[test]
fn hits_match_retired_python() {
    let g = golden();
    for (i, h) in g["hits"].as_array().unwrap().iter().enumerate() {
        let lay = &g["layouts"][h[0].as_u64().unwrap() as usize]["layout"];
        let mut q = lay.clone();
        (q["rows"], q["x"], q["y"]) = (h[1].clone(), h[2].clone(), h[3].clone());
        same(&run(OP_HIT, &q), &h[4], &format!("hit {i}"));
    }
}

fn request(window: [f64; 2], anchor: [f64; 2]) -> Value {
    json!({"scale": 1, "window": window, "anchor": anchor, "scroll": 0,
        "labels": {"endpoint": "API endpoint", "model": "Model ID", "credential_env": "Key"},
        "provider": "P", "compatible": true, "error_field": "", "error": "", "busy": false,
        "status": "ok", "status_error": false, "has_models": false,
        "allow_insecure": false, "revoke": false})
}

#[test]
fn panel_sits_beside_its_anchor_and_stays_in_the_window() {
    let at = |ax| run(OP_LAYOUT, &request([1280.0, 800.0], [ax, 770.0]))["rect"].clone();
    assert_eq!(at(1140.0), json!([612, 50, 1132, 770])); // left of it, not centred
    assert_eq!(at(20.0), json!([28, 50, 548, 770])); // no room on the left
    assert_eq!(at(5000.0)[2], 1272);
    assert_eq!(at(-5000.0)[0], 8);
}

#[test]
fn status_is_capped_at_three_lines_with_an_ellipsis() {
    let mut q = request([1280.0, 800.0], [1140.0, 770.0]);
    q["status"] = json!("discovery failed ".repeat(60));
    let out = run(OP_LAYOUT, &q);
    let lines: Vec<&str> = out["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item[0] == "status")
        .map(|item| item[3].as_str().unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert!(lines[2].ends_with('…') && !lines[1].ends_with('…'));
}

#[test]
fn caret_at_the_end_keeps_its_pixel_inside_the_clip() {
    let q = json!({"scale": 1, "control": [0, 0, 122, 35], "offset": 0, "caret": 500, "text": 500});
    assert_eq!(run(OP_FIELD_OFFSET, &q), json!(401.0)); // 100 px clip, 99 for text
}

#[test]
fn hit_boxes_are_half_open_and_clipped() {
    let mut q = run(OP_LAYOUT, &request([360.0, 260.0], [340.0, 245.0]));
    let find = |q: &Value, key: &str| {
        let c = q["controls"].as_array().unwrap().iter();
        c.clone().find(|c| c[0] == key).unwrap()[1].clone()
    };
    let close = find(&q, "close");
    (q["rows"], q["x"], q["y"]) = (Value::Null, close[0].clone(), close[1].clone());
    assert_eq!(run(OP_HIT, &q), json!(["control", "close"]));
    q["x"] = close[2].clone();
    assert_eq!(run(OP_HIT, &q), json!(["none"]));
    // A body control scrolled under the footer is not clickable through it.
    let hidden = find(&q, "credential_env");
    assert!(hidden[3].as_i64().unwrap() < q["body"][1].as_i64().unwrap());
    (q["x"], q["y"]) = (hidden[0].clone(), hidden[1].clone());
    assert_ne!(run(OP_HIT, &q), json!(["control", "credential_env"]));
}

#[test]
fn tab_skips_hidden_reasoning_and_puts_revoke_after_insecure() {
    let next = |focus: &str, compatible: bool, revoke: bool, back: bool| {
        run(
            OP_TAB,
            &json!({"order": ["model", "short_reasoning", "credential_env", "insecure", "cancel"],
                "focus": focus, "compatible": compatible, "revoke": revoke, "back": back}),
        )
    };
    assert_eq!(next("model", true, false, false), "short_reasoning");
    assert_eq!(next("model", false, false, false), "credential_env");
    assert_eq!(next("insecure", true, true, false), "revoke");
    assert_eq!(next("cancel", true, true, true), "revoke");
    assert_eq!(next("cancel", true, true, false), "model");
}

unsafe extern "C" fn host_pitch(_: *const u32, len: usize, _: *mut c_void, out: *mut f64) -> u32 {
    *out = len as f64 * 11.0 * 0.6;
    0
}

unsafe extern "C" fn host_fails(_: *const u32, _: usize, _: *mut c_void, _: *mut f64) -> u32 {
    1
}

#[test]
fn abi_reports_sizes_and_refuses_bad_input() {
    assert_eq!(narwhal_ui_ai_settings_popup_abi(), 1);
    let good = request([1280.0, 800.0], [1140.0, 770.0]);
    let send = |op, bytes: &[u8], measure, out: &mut [u8], need: &mut usize| unsafe {
        narwhal_ui_ai_settings_popup_call(
            op,
            bytes.as_ptr(),
            bytes.len(),
            measure,
            std::ptr::null_mut(),
            out.as_mut_ptr(),
            out.len(),
            need,
        )
    };
    let data = serde_json::to_vec(&good).unwrap();
    let (mut buf, mut need) = (vec![0u8; 65536], 0usize);
    let host = Some(host_pitch as _);
    assert_eq!(
        send(OP_LAYOUT, &data, host, &mut [7u8; 4], &mut need),
        STATUS_ERR_SHORT
    );
    let full = need;
    assert_eq!(send(OP_LAYOUT, &data, host, &mut buf, &mut need), STATUS_OK);
    assert_eq!(need, full);
    let answer: Value = serde_json::from_slice(&buf[..need]).unwrap();
    same(&answer, &run(OP_LAYOUT, &good), "ffi layout");

    need = 99;
    let mut refuse = |op, bytes: &[u8], measure| {
        assert_eq!(
            send(op, bytes, measure, &mut buf, &mut need),
            STATUS_ERR_ARG
        );
        assert_eq!(need, 99);
    };
    refuse(OP_LAYOUT, &data, None);
    refuse(OP_LAYOUT, &data, Some(host_fails as _));
    refuse(OP_LAYOUT, b"{\"scale\": 1", host);
    refuse(99, &data, host);
    for (key, bad) in [
        ("scale", json!(0)),
        ("scale", json!(1e300)),
        ("window", json!([0, 800])),
        ("anchor", json!([1])),
        ("status", json!(null)),
        ("labels", json!({})),
    ] {
        let mut q = good.clone();
        q[key] = bad;
        refuse(OP_LAYOUT, &serde_json::to_vec(&q).unwrap(), host);
    }
    let empty = json!({"scale": 1, "body": [0, 0, 9, 9], "control": [0, 0, 9, 9],
        "count": 0, "index": 0, "offset": 0});
    refuse(OP_DROPDOWN, &serde_json::to_vec(&empty).unwrap(), host);
}
