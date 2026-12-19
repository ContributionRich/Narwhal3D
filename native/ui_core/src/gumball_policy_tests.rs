//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Hand-derived unit tests, frozen pre-retirement parity verification,
//! double-click / Esc-cancel relocate tests, and FFI soundness tests for
//! `gumball_policy` (#381).

use crate::gumball_policy::{
    alignment_is_implemented, alignment_not_implemented_message, alt_release_ends_copy,
    canonical_alignment, copy_is_available, copy_not_available_message, double_click_step,
    drag_label, is_relocated, menu_action_plan, menu_entry, menu_is_implemented,
    menu_not_implemented_message, menu_rows, mode_is_implemented, mode_not_implemented_message,
    numeric_kind, numeric_not_available_message, numeric_prompt, relocate_drag_delta,
    relocate_offset, relocated_origin, snappy_applies, toggle_copy, tooltip, MenuRowState,
    RelocateSession, ALT_HOLD_MS, DOUBLE_CLICK_SECONDS, MENU_ENTRIES,
};
use crate::gumball_policy_ffi::{
    narwhal_ui_gumball_policy_abi, narwhal_ui_gumball_policy_eval, OP_MENU_ACTION, OP_MENU_ROWS,
    OP_TABLES, STATUS_BAD_ARG, STATUS_BAD_SCHEMA, STATUS_OK, STATUS_SHORT,
};
use serde_json::{json, Value};

fn call_ffi(op: u32, payload: &Value) -> (u32, Option<Value>) {
    let input = serde_json::to_vec(payload).unwrap();
    let mut required = 0usize;
    let mut buf = vec![0u8; 8192];
    let rc = unsafe {
        narwhal_ui_gumball_policy_eval(
            op,
            input.as_ptr(),
            input.len(),
            buf.as_mut_ptr(),
            buf.len(),
            &mut required,
        )
    };
    if rc == STATUS_SHORT {
        buf.resize(required, 0);
        let rc2 = unsafe {
            narwhal_ui_gumball_policy_eval(
                op,
                input.as_ptr(),
                input.len(),
                buf.as_mut_ptr(),
                buf.len(),
                &mut required,
            )
        };
        let parsed = if rc2 == STATUS_OK {
            Some(serde_json::from_slice(&buf[..required]).unwrap())
        } else {
            None
        };
        return (rc2, parsed);
    }
    let parsed = if rc == STATUS_OK {
        Some(serde_json::from_slice(&buf[..required]).unwrap())
    } else {
        None
    };
    (rc, parsed)
}

fn opt_v3(v: &Value) -> Option<[f64; 3]> {
    let a = v.as_array()?;
    Some([
        a[0].as_f64().unwrap(),
        a[1].as_f64().unwrap(),
        a[2].as_f64().unwrap(),
    ])
}

#[test]
fn hand_derived_mode_truthfulness_and_refusals() {
    for m in [
        "move",
        "rotate",
        "scale",
        "origin",
        "plane",
        "scale2d",
        "scale3d",
        "menu",
        "extrude_axis",
        "extrude_plane",
        "extrude_scale",
        "extrude_open",
    ] {
        assert!(mode_is_implemented(m), "{m} should be implemented");
    }
    for unimpl in ["extrude", "extrude_both", "cut"] {
        assert!(
            !mode_is_implemented(unimpl),
            "{unimpl} must stay unimplemented"
        );
        let msg = mode_not_implemented_message(unimpl, Some("rotate"));
        assert!(msg.contains("not implemented yet"), "{unimpl}: {msg}");
    }
    assert!(mode_not_implemented_message("extrude", Some("rotate")).contains("Rotate"));
    assert!(mode_not_implemented_message("extrude_both", None).contains("Both Sides"));
    assert!(mode_not_implemented_message("cut", None).contains("Cut"));
}

#[test]
fn hand_derived_every_menu_entry_maps_to_action_or_explicit_refusal() {
    assert_eq!(MENU_ENTRIES.len(), 15);
    for entry in MENU_ENTRIES {
        let (rc, val) = call_ffi(
            OP_MENU_ACTION,
            &json!({"key": entry.key, "is_relocated": false}),
        );
        assert_eq!(rc, STATUS_OK);
        let val = val.unwrap();
        assert_eq!(val, menu_action_plan(entry.key, false));
        if entry.implemented {
            assert_eq!(val["implemented"], json!(true), "entry {}", entry.key);
            assert_ne!(val["action"], json!("none"), "entry {}", entry.key);
        } else {
            assert_eq!(val["implemented"], json!(false), "entry {}", entry.key);
            assert_eq!(val["action"], json!("none"), "entry {}", entry.key);
            let msg = val["message"].as_str().unwrap();
            assert!(
                msg.contains("not implemented yet"),
                "entry {} must report refusal: {msg}",
                entry.key
            );
        }
    }
    // Unknown menu key also fails explicitly by name.
    assert!(!menu_is_implemented("does_not_exist"));
    assert!(menu_not_implemented_message("does_not_exist").contains("not a Gumball menu entry"));
}

#[test]
fn hand_derived_double_click_window_and_relocate_cancel_on_esc() {
    // Injected clock tests for double-click window (0.5 s).
    let key = json!(["move", 0]);
    let other = json!(["move", 1]);
    let s1 = double_click_step(0.0, None, Some(&key), 10.0, DOUBLE_CLICK_SECONDS).unwrap();
    assert!(!s1.is_double_click);
    // Second click within 0.5 s triggers double-click and resets last click to (0.0, None).
    let s2 = double_click_step(
        s1.new_last_time,
        s1.new_last_key.as_ref(),
        Some(&key),
        10.25,
        DOUBLE_CLICK_SECONDS,
    )
    .unwrap();
    assert!(s2.is_double_click);
    assert_eq!(s2.new_last_time, 0.0);
    assert!(s2.new_last_key.is_none());
    // Third rapid click does NOT trigger a second double-click.
    let s3 = double_click_step(
        s2.new_last_time,
        s2.new_last_key.as_ref(),
        Some(&key),
        10.4,
        DOUBLE_CLICK_SECONDS,
    )
    .unwrap();
    assert!(!s3.is_double_click);
    // Different handle key does NOT double-click.
    let s4 = double_click_step(
        s3.new_last_time,
        s3.new_last_key.as_ref(),
        Some(&other),
        10.45,
        DOUBLE_CLICK_SECONDS,
    )
    .unwrap();
    assert!(!s4.is_double_click);
    // Exact boundary dt == 0.5 triggers.
    let s5 = double_click_step(
        s4.new_last_time,
        s4.new_last_key.as_ref(),
        Some(&other),
        10.95,
        DOUBLE_CLICK_SECONDS,
    )
    .unwrap();
    assert!(s5.is_double_click);

    // Relocate gesture session: begin on MOVE arrow, preview motion, cancel on Esc restores offset0.
    let (mut session, prompt) = RelocateSession::begin(
        "move",
        0,
        [1.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        [1.5, -2.0, 0.0],
        Some("Move x"),
        Some(42),
    )
    .unwrap();
    assert!(prompt.contains("Relocate the Gumball on Move x"));
    assert!(session.motion_translate([15.0, 99.0, -3.0]));
    // Only along x: delta = [5, 0, 0], offset = [6.5, -2, 0].
    assert_eq!(session.offset, [6.5, -2.0, 0.0]);
    let (restored_offset, restored_turn) = session.cancel();
    assert_eq!(restored_offset, [1.5, -2.0, 0.0]);
    assert_eq!(restored_turn, Some(42));

    // Unsupported handles (scale/origin) refuse relocate begin.
    assert!(
        RelocateSession::begin("scale", 0, [1.0, 0.0, 0.0], [0.0; 3], [0.0; 3], None, None,)
            .is_none()
    );

    // Commit on rotate arc reports turned degrees.
    let (mut rot_session, rot_prompt) = RelocateSession::begin(
        "rotate",
        2,
        [0.0, 0.0, 1.0],
        [0.0; 3],
        [0.0; 3],
        Some("Rotate z"),
        Some(7),
    )
    .unwrap();
    assert!(rot_prompt.contains("Turn the Gumball"));
    assert!(rot_session.motion_rotate(std::f64::consts::FRAC_PI_4, Some(8)));
    assert_eq!(
        rot_session.commit(),
        "Gumball turned 45 deg about z  (Reset Gumball to undo)"
    );
}

#[test]
fn hand_derived_numeric_alignment_copy_snappy_tooltip_and_labels() {
    assert_eq!(numeric_kind("move"), Some("distance"));
    assert_eq!(numeric_kind("rotate"), Some("angle"));
    assert_eq!(numeric_kind("scale2d"), Some("factor"));
    assert_eq!(numeric_kind("plane"), None);
    assert_eq!(numeric_prompt("plane", Some(2)), None);
    assert_eq!(
        numeric_prompt("scale2d", Some(2)),
        Some("Scale factor (xy):".to_string())
    );
    assert_eq!(
        numeric_prompt("move", Some(1)),
        Some("Distance (y):".to_string())
    );

    assert_eq!(canonical_alignment(Some("  cplane ")), Some("CPlane"));
    assert!(alignment_is_implemented(Some("object")));
    assert!(!alignment_is_implemented(Some("bogus")));
    assert!(alignment_not_implemented_message(Some("Object"), Some("Mesh")).contains("Mesh"));

    assert!(copy_is_available("move"));
    assert!(copy_is_available("plane"));
    assert!(copy_is_available("origin"));
    assert!(!copy_is_available("rotate"));
    assert!(!copy_is_available("scale"));
    assert!(!toggle_copy(true));
    assert!(toggle_copy(false));
    assert!(!alt_release_ends_copy(Some(249.9), ALT_HOLD_MS));
    assert!(alt_release_ends_copy(Some(250.0), ALT_HOLD_MS));
    assert!(!alt_release_ends_copy(None, ALT_HOLD_MS));

    assert!(snappy_applies("origin"));
    assert!(!snappy_applies("move"));
    assert!(!snappy_applies("rotate"));
    assert!(!snappy_applies("scale"));

    assert!(!tooltip("move").is_empty());
    assert!(tooltip("unknown").is_empty());
    assert_eq!(
        drag_label("rotate", Some(2), std::f64::consts::FRAC_PI_2),
        "Gumball: rotated 90 deg about z"
    );
    assert_eq!(
        drag_label("scale2d", Some(0), 2.5),
        "Gumball: scaled 2.5 in the yz plane"
    );
}

#[test]
fn frozen_pre_retirement_python_parity_trace_matches_exactly() {
    let trace: Value =
        serde_json::from_str(include_str!("../tests/data/gumball_policy_trace.json")).unwrap();
    assert_eq!(trace["schema"], json!(1));

    for case in trace["mode_cases"].as_array().unwrap() {
        let mode = case["mode"].as_str().unwrap();
        assert_eq!(
            mode_is_implemented(mode),
            case["implemented"].as_bool().unwrap(),
            "mode {mode}"
        );
        assert_eq!(
            mode_not_implemented_message(mode, None),
            case["not_implemented_messages"]["none"].as_str().unwrap()
        );
        assert_eq!(
            mode_not_implemented_message(mode, Some("rotate")),
            case["not_implemented_messages"]["rotate"].as_str().unwrap()
        );
        assert_eq!(
            mode_not_implemented_message(mode, Some("move")),
            case["not_implemented_messages"]["move"].as_str().unwrap()
        );
        assert_eq!(
            snappy_applies(mode),
            case["snappy_applies"].as_bool().unwrap()
        );
    }

    for case in trace["numeric_cases"].as_array().unwrap() {
        let mode = case["mode"].as_str().unwrap();
        assert_eq!(
            numeric_kind(mode),
            case["kind"].as_str(),
            "numeric_kind({mode})"
        );
        for (ax_key, ax_val) in [
            (None, "None"),
            (Some(0), "0"),
            (Some(1), "1"),
            (Some(2), "2"),
        ] {
            assert_eq!(
                numeric_prompt(mode, ax_key).as_deref(),
                case["prompts"][ax_val].as_str(),
                "numeric_prompt({mode}, {ax_val})"
            );
        }
        assert_eq!(
            numeric_not_available_message(mode),
            case["not_available_message"].as_str().unwrap()
        );
    }

    for case in trace["alignment_cases"].as_array().unwrap() {
        let name = case["input"].as_str();
        assert_eq!(canonical_alignment(name), case["canonical"].as_str());
        assert_eq!(
            alignment_is_implemented(name),
            case["implemented"].as_bool().unwrap()
        );
        assert_eq!(
            alignment_not_implemented_message(name, None),
            case["not_implemented_none"].as_str().unwrap()
        );
        assert_eq!(
            alignment_not_implemented_message(name, Some("Mesh")),
            case["not_implemented_mesh"].as_str().unwrap()
        );
    }

    for case in trace["copy_cases"].as_array().unwrap() {
        let kind = case["kind"].as_str().unwrap();
        assert_eq!(
            copy_is_available(kind),
            case["available"].as_bool().unwrap()
        );
        assert_eq!(
            copy_not_available_message(kind),
            case["not_available_message"].as_str().unwrap()
        );
    }
    assert_eq!(
        toggle_copy(false),
        trace["toggle_copy"]["from_false"].as_bool().unwrap()
    );
    assert_eq!(
        toggle_copy(true),
        trace["toggle_copy"]["from_true"].as_bool().unwrap()
    );
    for case in trace["alt_release_cases"].as_array().unwrap() {
        let held = case["held_ms"].as_f64();
        let hold = case["hold_ms"].as_f64().unwrap();
        assert_eq!(
            alt_release_ends_copy(held, hold),
            case["ends_copy"].as_bool().unwrap()
        );
    }

    for case in trace["relocate_cases"]["relocated_origin"]
        .as_array()
        .unwrap()
    {
        let def = opt_v3(&case["default"]).unwrap();
        let off = opt_v3(&case["offset"]);
        let want = opt_v3(&case["result"]).unwrap();
        assert_eq!(relocated_origin(def, off), want);
    }
    for case in trace["relocate_cases"]["relocate_offset"]
        .as_array()
        .unwrap()
    {
        let cur = opt_v3(&case["current"]);
        let d = opt_v3(&case["delta"]).unwrap();
        let want = opt_v3(&case["result"]).unwrap();
        assert_eq!(relocate_offset(cur, d), want);
    }
    for case in trace["relocate_cases"]["is_relocated"].as_array().unwrap() {
        let off = opt_v3(&case["offset"]);
        assert_eq!(is_relocated(off), case["result"].as_bool().unwrap());
    }
    for case in trace["relocate_cases"]["relocate_drag_delta"]
        .as_array()
        .unwrap()
    {
        let kind = case["kind"].as_str().unwrap();
        let axis_dir = opt_v3(&case["axis_dir"]);
        let start = opt_v3(&case["start"]).unwrap();
        let cursor = opt_v3(&case["cursor"]).unwrap();
        let got = relocate_drag_delta(kind, axis_dir, start, cursor);
        let want = opt_v3(&case["result"]);
        assert_eq!(got, want, "relocate_drag_delta {kind}");
    }

    let want_entries: Vec<(String, String, bool)> = trace["menu_entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e[0].as_str().unwrap().to_string(),
                e[1].as_str().unwrap().to_string(),
                e[2].as_bool().unwrap(),
            )
        })
        .collect();
    let got_entries: Vec<(String, String, bool)> = MENU_ENTRIES
        .iter()
        .map(|e| (e.label.to_string(), e.key.to_string(), e.implemented))
        .collect();
    assert_eq!(got_entries, want_entries);

    for case in trace["menu_lookup_cases"].as_array().unwrap() {
        let key = case["key"].as_str().unwrap();
        let got_entry = menu_entry(key).map(|e| json!([e.label, e.key, e.implemented]));
        assert_eq!(
            got_entry.as_ref(),
            case["entry"].as_array().map(|_| &case["entry"])
        );
        assert_eq!(
            menu_is_implemented(key),
            case["implemented"].as_bool().unwrap()
        );
        assert_eq!(
            menu_not_implemented_message(key),
            case["not_implemented_message"].as_str().unwrap()
        );
    }

    for sc in trace["menu_row_states"].as_array().unwrap() {
        let st = &sc["state"];
        let offset = opt_v3(&st["offset"]);
        let rows = menu_rows(&MenuRowState {
            enabled: st["enabled"].as_bool().unwrap(),
            snappy: st["snappy"].as_bool().unwrap(),
            alignment: st["alignment"].as_str().unwrap(),
            drag_strength: st["drag_strength"].as_f64().unwrap(),
            is_relocated: is_relocated(offset),
            autoreset: st["autoreset"].as_bool().unwrap(),
            rotate_view_around: st["rotate_view_around"].as_bool().unwrap(),
        });
        let want_rows = sc["rows"].as_array().unwrap();
        assert_eq!(rows.len(), want_rows.len());
        for (got, want) in rows.iter().zip(want_rows) {
            assert_eq!(got.key, want["key"].as_str().unwrap());
            assert_eq!(got.text, want["text"].as_str().unwrap());
            assert_eq!(
                got.separator_after,
                want["separator_after"].as_bool().unwrap()
            );
        }
    }

    for case in trace["tooltip_cases"].as_array().unwrap() {
        let kind = case["kind"].as_str().unwrap();
        let want: Vec<&str> = case["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(tooltip(kind), want.as_slice(), "tooltip({kind})");
    }

    for case in trace["drag_label_cases"].as_array().unwrap() {
        let kind = case["kind"].as_str().unwrap();
        let axis = case["axis"].as_i64();
        let amount = case["amount"].as_f64().unwrap();
        assert_eq!(
            drag_label(kind, axis, amount),
            case["label"].as_str().unwrap(),
            "drag_label({kind}, {axis:?}, {amount})"
        );
    }

    let mut last_t = 0.0;
    let mut last_k: Option<Value> = None;
    for ev in trace["double_click_trace"].as_array().unwrap() {
        let key = ev.get("key").filter(|v| !v.is_null());
        let now = ev["now"].as_f64().unwrap();
        let out =
            double_click_step(last_t, last_k.as_ref(), key, now, DOUBLE_CLICK_SECONDS).unwrap();
        assert_eq!(
            out.is_double_click,
            ev["is_double_click"].as_bool().unwrap()
        );
        assert_eq!(out.new_last_time, ev["new_last_time"].as_f64().unwrap());
        let want_k = ev.get("new_last_key").filter(|v| !v.is_null()).cloned();
        assert_eq!(out.new_last_key, want_k);
        last_t = out.new_last_time;
        last_k = out.new_last_key;
    }
}

#[test]
fn ffi_contract_bounds_short_buffer_overlap_and_round_trip() {
    assert_eq!(narwhal_ui_gumball_policy_abi(), 1);

    let (rc, tables) = call_ffi(OP_TABLES, &json!({}));
    assert_eq!(rc, STATUS_OK);
    let tables = tables.unwrap();
    assert_eq!(tables["menu_entries"].as_array().unwrap().len(), 15);

    // Short buffer reports required length without writing output.
    let mut req = 0usize;
    let mut tiny = [0xAAu8; 4];
    let rc_short = unsafe {
        narwhal_ui_gumball_policy_eval(
            OP_TABLES,
            std::ptr::null(),
            0,
            tiny.as_mut_ptr(),
            tiny.len(),
            &mut req,
        )
    };
    assert_eq!(rc_short, STATUS_SHORT);
    assert!(req > 100);
    assert_eq!(tiny, [0xAA; 4]);

    // Null required_out or overlapping input/output fails closed.
    assert_eq!(
        unsafe {
            narwhal_ui_gumball_policy_eval(
                OP_TABLES,
                std::ptr::null(),
                0,
                tiny.as_mut_ptr(),
                tiny.len(),
                std::ptr::null_mut(),
            )
        },
        STATUS_BAD_ARG
    );
    let mut shared = *b"{}";
    let mut req2 = 0usize;
    assert_eq!(
        unsafe {
            narwhal_ui_gumball_policy_eval(
                OP_TABLES,
                shared.as_ptr(),
                shared.len(),
                shared.as_mut_ptr(),
                shared.len(),
                &mut req2,
            )
        },
        STATUS_BAD_ARG
    );

    // Invalid schema / non-finite numbers fail closed with STATUS_BAD_SCHEMA.
    let bad = b"not json";
    assert_eq!(
        unsafe {
            narwhal_ui_gumball_policy_eval(
                OP_MENU_ROWS,
                bad.as_ptr(),
                bad.len(),
                tiny.as_mut_ptr(),
                tiny.len(),
                &mut req2,
            )
        },
        STATUS_BAD_SCHEMA
    );
}
