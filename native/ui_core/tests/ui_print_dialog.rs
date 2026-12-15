//! Print dialog ABI 1 (A4 #3): parity with the retired Python `printdialog` layout,
//! dropdown, hit, notes, page and preview geometry, and fail-closed input handling.

use narwhal_ui_core::ui_print_dialog::{
    call, narwhal_ui_print_dialog_abi, narwhal_ui_print_dialog_call, text_width, OP_DROPDOWN,
    OP_HIT, OP_LAYOUT, OP_NOTES, OP_PAGE_RECT, OP_PREVIEW_LINES, OP_TEXT_WIDTH, STATUS_ERR_ARG,
    STATUS_ERR_SHORT, STATUS_OK,
};
use serde_json::{json, Value};

fn golden() -> Value {
    let path = std::env::var("NARWHAL_PRINT_DIALOG_GOLDEN").unwrap_or_else(|_| {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/data/print_dialog_golden.json"
        )
        .to_owned()
    });
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Bit-exact comparison: every float must equal the retired Python's.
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
    for (i, case) in g["layouts"].as_array().unwrap().iter().enumerate() {
        let got = call(OP_LAYOUT, &case["request"]).expect("layout refused");
        same(&got, &case["layout"], &format!("layout {i}"));
    }
}

#[test]
fn hit_and_notes_match_retired_python() {
    let g = golden();
    let layouts = g["layouts"].as_array().unwrap();
    for h in g["hits"].as_array().unwrap() {
        let lay = &layouts[h["layout"].as_u64().unwrap() as usize]["layout"];
        let got = call(OP_HIT, &json!({"layout": lay, "x": h["x"], "y": h["y"]})).unwrap();
        assert_eq!(got, h["hit"], "hit at {} {}", h["x"], h["y"]);
    }
    for (case, want) in layouts.iter().zip(g["notes"].as_array().unwrap()) {
        let got = call(OP_NOTES, &json!({"layout": case["layout"]})).unwrap();
        same(&got, want, "notes");
    }
}

#[test]
fn dropdown_matches_layout_placement() {
    // The standalone op places a list exactly as the layout did for its open row.
    let g = golden();
    let mut checked = 0;
    for case in g["layouts"].as_array().unwrap() {
        let req = &case["request"];
        let Some(dd) = req["dropdown"].as_object() else {
            continue;
        };
        let lay = &case["layout"];
        let row = dd["row"].as_u64().unwrap() as usize;
        let labels = &dd["labels"];
        let got = call(
            OP_DROPDOWN,
            &json!({"layout": lay, "box": lay["rows"][row][1], "region_h": req["region_h"],
                    "n": labels.as_array().unwrap().len(), "labels": labels}),
        )
        .unwrap();
        same(&got, &lay["dropdown"], "dropdown");
        checked += 1;
    }
    assert!(checked > 20, "only {checked} open lists");
}

#[test]
fn text_page_and_preview_match_retired_python() {
    let g = golden();
    for w in g["widths"].as_array().unwrap() {
        let got = call(
            OP_TEXT_WIDTH,
            &json!({"size": w["size"], "texts": w["texts"]}),
        )
        .unwrap();
        same(&got, &w["widths"], "text_width");
    }
    for p in g["pages"].as_array().unwrap() {
        same(&call(OP_PAGE_RECT, p).unwrap(), &p["rect"], "page_rect");
    }
    for l in g["lines"].as_array().unwrap() {
        same(
            &call(OP_PREVIEW_LINES, l).unwrap(),
            &l["lines"],
            "preview_lines",
        );
    }
}

#[test]
fn text_width_costs_unknown_glyphs_wide() {
    assert_eq!(text_width("", 13.0), 0.0);
    // One unknown glyph: 0.70 em * 13 * 1.10 + 0.5.
    assert_eq!(text_width("\u{6f22}", 13.0), 0.70 * 13.0 * 1.10 + 0.5);
}

#[test]
fn refuses_bad_requests_without_output() {
    assert_eq!(narwhal_ui_print_dialog_abi(), 1);
    assert!(call(99, &json!({})).is_none());
    assert!(call(OP_TEXT_WIDTH, &json!({"size": "13", "texts": []})).is_none());
    assert!(call(
        OP_PAGE_RECT,
        &json!({"preview": [0, 0, 1], "page_w": 1, "page_h": 1, "margin": 0})
    )
    .is_none());
    let mut req = golden()["layouts"][0]["request"].clone();
    req["visible"] = json!(0);
    assert!(call(OP_LAYOUT, &req).is_none());
    let input = br#"{"size": 13.0, "texts": ["Print"]}"#;
    let mut need = 0usize;
    let mut small = [0u8; 2];
    let status = unsafe {
        narwhal_ui_print_dialog_call(
            OP_TEXT_WIDTH,
            input.as_ptr(),
            input.len(),
            small.as_mut_ptr(),
            small.len(),
            &mut need,
        )
    };
    assert_eq!((status, small), (STATUS_ERR_SHORT, [0, 0]));
    let mut out = vec![0u8; need];
    let status = unsafe {
        narwhal_ui_print_dialog_call(
            OP_TEXT_WIDTH,
            input.as_ptr(),
            input.len(),
            out.as_mut_ptr(),
            out.len(),
            &mut need,
        )
    };
    assert_eq!(status, STATUS_OK);
    assert_eq!(out.len(), need);
    let bad = b"{not json";
    let status = unsafe {
        narwhal_ui_print_dialog_call(
            OP_TEXT_WIDTH,
            bad.as_ptr(),
            bad.len(),
            out.as_mut_ptr(),
            out.len(),
            &mut need,
        )
    };
    assert_eq!(status, STATUS_ERR_ARG);
}

#[test]
fn hit_boxes_are_half_open() {
    let g = golden();
    let case = g["layouts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["request"]["scale"] == json!(1.0) && c["request"]["region_w"] == json!(1632.0))
        .unwrap();
    let lay = &case["layout"];
    let p: Vec<f64> = lay["panel"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    let at = |x: f64, y: f64| call(OP_HIT, &json!({"layout": lay, "x": x, "y": y})).unwrap();
    assert_eq!(at(p[0], p[1]), json!(["panel", null]));
    assert_eq!(at(p[0] + p[2], p[1]), Value::Null);
    assert_eq!(at(p[0], p[1] + p[3]), Value::Null);
}

#[test]
fn list_opens_downward_when_it_fits_exactly() {
    // Room below the box for exactly three 24 px items: the list must open downward.
    let lay = json!({"panel": [0.0, 0.0, 1000.0, 700.0], "title": [0.0, 670.0, 1000.0, 30.0],
                     "rows": [], "preview": [500.0, 0.0, 1.0, 1.0], "buttons": [],
                     "dropdown": [], "scale": 1.0});
    let bx = json!([100.0, 14.0 + 72.0, 300.0, 26.0]);
    let got = call(
        OP_DROPDOWN,
        &json!({"layout": lay, "box": bx, "n": 3, "region_h": 700.0, "labels": null}),
    )
    .unwrap();
    assert_eq!(got[0], json!([100.0, 62.0, 300.0, 24.0]));
    assert_eq!(got[2], json!([100.0, 14.0, 300.0, 24.0]));
}
