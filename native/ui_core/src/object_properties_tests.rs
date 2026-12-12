//! Unit tests and `MaybeUninit` FFI soundness tests for `object_properties` (#524).

use crate::object_properties::{
    aggregate_capabilities, aggregate_selection, aggregate_values, capability_for_field,
    validate_object_properties, AggregateState, DISPLAY_COLOR_SOURCES, FIELD_NAMES,
    LINETYPE_SOURCES, MIXED, NO_SELECTED_OBJECT_REASON, PRINT_COLOR_SOURCES, PRINT_WIDTH_SOURCES,
    RHINO3DM_UNREPRESENTABLE, UNAVAILABLE, UNREPRESENTABLE_REASON,
};
use crate::object_properties_ffi::{
    narwhal_ui_object_properties_abi, narwhal_ui_object_properties_call, OP_AGGREGATE,
    OP_AGGREGATE_CAPABILITIES, OP_AGGREGATE_VALUES, OP_CAPABILITY, OP_SCHEMA, OP_VALIDATE,
    STATUS_INVALID, STATUS_OK, STATUS_SHORT,
};
use serde_json::{json, Map, Value};
use std::mem::MaybeUninit;

fn obj(val: Value) -> Map<String, Value> {
    val.as_object().expect("expected JSON object").clone()
}

fn call_ffi_json(op: u32, payload: &[u8]) -> Value {
    let mut len_uninit = MaybeUninit::<usize>::uninit();
    let status = unsafe {
        narwhal_ui_object_properties_call(
            op,
            if payload.is_empty() {
                std::ptr::null()
            } else {
                payload.as_ptr()
            },
            payload.len(),
            std::ptr::null_mut(),
            0,
            len_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(status, STATUS_SHORT);
    let needed = unsafe { len_uninit.assume_init() };
    assert!(needed > 0);

    let mut buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); needed];
    let mut written_uninit = MaybeUninit::<usize>::uninit();
    let status2 = unsafe {
        narwhal_ui_object_properties_call(
            op,
            if payload.is_empty() {
                std::ptr::null()
            } else {
                payload.as_ptr()
            },
            payload.len(),
            buf.as_mut_ptr() as *mut u8,
            needed,
            written_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(status2, STATUS_OK);
    let written = unsafe { written_uninit.assume_init() };
    assert_eq!(written, needed);

    let initialized: Vec<u8> = buf
        .into_iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    serde_json::from_slice(&initialized).expect("valid JSON output")
}

#[test]
fn two_objects_equal_values_aggregate_to_that_value() {
    let a = obj(json!({
        "type": "curve",
        "name": "EdgeA",
        "layer": "Layer 01",
        "display_color_source": "layer",
        "display_color": [1, 2, 3],
        "linetype": "Continuous",
        "linetype_source": "layer",
        "linetype_scale": 1.0,
        "print_color_source": "display",
        "print_color": [1, 2, 3],
        "print_width_source": "default",
        "print_width": 0.25,
        "no_print": false,
        "hyperlink": "https://example.invalid"
    }));
    let b = a.clone();
    let rows = aggregate_selection(&[a, b]).expect("valid selection");

    assert_eq!(rows["type"]["state"], "same");
    assert_eq!(rows["type"]["value"], "curve");
    assert_eq!(rows["type"]["available"], true);
    assert_eq!(rows["layer"]["state"], "same");
    assert_eq!(rows["layer"]["value"], "Layer 01");
    assert_eq!(rows["display_color"]["state"], "same");
    assert_eq!(rows["display_color"]["value"], json!([1, 2, 3]));
    assert_eq!(rows["print_width"]["state"], "same");
    assert_eq!(rows["print_width"]["value"], 0.25);
    assert_eq!(rows["no_print"]["state"], "same");
    assert_eq!(rows["no_print"]["value"], false);
}

#[test]
fn different_values_and_partial_presence_give_mixed() {
    let a = obj(json!({
        "type": "curve",
        "name": "A",
        "layer": "Layer 01",
        "print_width": 0.5
    }));
    let b = obj(json!({
        "type": "curve",
        "name": "B",
        "layer": "Layer 02"
    }));
    let rows = aggregate_selection(&[a, b]).expect("valid selection");

    assert_eq!(rows["type"]["state"], "same");
    assert_eq!(rows["type"]["value"], "curve");
    assert_eq!(rows["name"]["state"], MIXED);
    assert_eq!(rows["name"]["value"], Value::Null);
    assert_eq!(rows["name"]["available"], true);
    assert_eq!(rows["layer"]["state"], MIXED);
    // Present value alongside missing (null) value must be MIXED, never collapsed.
    assert_eq!(rows["print_width"]["state"], MIXED);
    assert_eq!(rows["print_width"]["value"], Value::Null);
    assert_eq!(rows["print_width"]["available"], true);
}

#[test]
fn partly_present_and_all_missing_aggregate_rules() {
    // Partly present with agreeing non-null values and a middle None -> MIXED.
    let mid_none = aggregate_values(&[json!("Layer 01"), Value::Null, json!("Layer 01")]);
    assert_eq!(mid_none.state, AggregateState::Mixed);
    assert_eq!(mid_none.value, None);
    assert!(mid_none.available);
    assert_eq!(mid_none.first_index, None);

    // Partly present with a leading None before agreeing non-null values -> MIXED.
    // Guards `present_count == values.len()` when `first_idx > 0`.
    for seq in [
        vec![Value::Null, json!("Layer 01")],
        vec![Value::Null, json!("Layer 01"), json!("Layer 01")],
        vec![Value::Null, Value::Null, json!(0.25)],
    ] {
        let agg = aggregate_values(&seq);
        assert_eq!(agg.state, AggregateState::Mixed);
        assert_eq!(agg.value, None);
        assert!(agg.available);
        assert_eq!(agg.first_index, None);
    }

    // All missing -> UNAVAILABLE.
    let all_none = aggregate_values(&[Value::Null, Value::Null]);
    assert_eq!(all_none.state, AggregateState::Unavailable);
    assert_eq!(all_none.value, None);
    assert!(!all_none.available);
    assert_eq!(all_none.first_index, None);

    // Also verify through aggregate_selection when the first object omits a field
    // and later objects agree on it (leading None -> MIXED), and when all omit it (-> UNAVAILABLE).
    let a = obj(json!({"type": "curve"}));
    let b = obj(json!({"type": "curve", "layer": "Layer 01"}));
    let c = obj(json!({"type": "curve", "layer": "Layer 01"}));
    let rows = aggregate_selection(&[a, b, c]).expect("valid selection");
    assert_eq!(rows["type"]["state"], "same");
    assert_eq!(rows["layer"]["state"], MIXED);
    assert_eq!(rows["layer"]["value"], Value::Null);
    assert_eq!(rows["layer"]["available"], true);
    assert_eq!(rows["name"]["state"], UNAVAILABLE);
    assert_eq!(rows["name"]["value"], Value::Null);
    assert_eq!(rows["name"]["available"], false);
}

#[test]
fn unrepresentable_field_gives_unavailable_never_mixed() {
    let a = obj(json!({
        "name": "A",
        "display_mode": {"Perspective": "Wireframe"},
        "cast_shadows": true,
        "receive_shadows": true,
        "isocurve_density": 1,
        "show_isocurves": true,
        "custom_mesh": true,
        "custom_mesh_settings": {"density": 0.5}
    }));
    let b = obj(json!({
        "name": "B",
        "display_mode": {"Perspective": "Shaded"},
        "cast_shadows": false,
        "receive_shadows": false,
        "isocurve_density": 3,
        "show_isocurves": false,
        "custom_mesh": false,
        "custom_mesh_settings": {"density": 1.0}
    }));

    let rows = aggregate_selection(&[a, b]).expect("valid selection");
    assert_eq!(rows["name"]["state"], MIXED);

    // Every unrepresentable field MUST report UNAVAILABLE (never MIXED),
    // even when the two selected objects carry differing values.
    for field in RHINO3DM_UNREPRESENTABLE {
        assert_eq!(
            rows[field]["state"], UNAVAILABLE,
            "unrepresentable field {field} must be UNAVAILABLE, never MIXED"
        );
        assert_eq!(rows[field]["value"], Value::Null);
        assert_eq!(rows[field]["available"], false);
    }

    // Capabilities for unrepresentable fields carry the rhino3dm reason.
    let caps = aggregate_capabilities(2);
    for field in RHINO3DM_UNREPRESENTABLE {
        assert_eq!(caps[field]["available"], false);
        assert_eq!(caps[field]["persistent"], false);
        assert_eq!(caps[field]["reason"], UNREPRESENTABLE_REASON);
    }
    assert_eq!(caps["layer"]["available"], true);
    assert_eq!(caps["layer"]["persistent"], true);
    assert_eq!(caps["layer"]["reason"], "");
}

#[test]
fn empty_selection_is_handled_identically() {
    // Empty selection -> all 21 fields UNAVAILABLE with value=null, available=false.
    let rows = aggregate_selection(&[]).expect("empty selection is valid");
    assert_eq!(rows.len(), FIELD_NAMES.len());
    for field in FIELD_NAMES {
        assert_eq!(rows[field]["state"], UNAVAILABLE);
        assert_eq!(rows[field]["value"], Value::Null);
        assert_eq!(rows[field]["available"], false);
    }

    // Empty selection capabilities -> all 21 fields unsupported with "no selected object".
    let caps = aggregate_capabilities(0);
    assert_eq!(caps.len(), FIELD_NAMES.len());
    for field in FIELD_NAMES {
        assert_eq!(caps[field]["available"], false);
        assert_eq!(caps[field]["persistent"], false);
        assert_eq!(caps[field]["reason"], NO_SELECTED_OBJECT_REASON);
    }

    // Empty aggregate_values -> UNAVAILABLE.
    let agg = aggregate_values(&[]);
    assert_eq!(agg.state, AggregateState::Unavailable);
    assert_eq!(agg.value, None);
    assert!(!agg.available);
}

#[test]
fn every_invalid_source_string_is_refused() {
    // Valid source strings (including mixed case) are accepted.
    for s in DISPLAY_COLOR_SOURCES {
        validate_object_properties(&obj(json!({"display_color_source": s}))).unwrap();
        validate_object_properties(&obj(json!({"display_color_source": s.to_uppercase()})))
            .unwrap();
    }
    for s in PRINT_COLOR_SOURCES {
        validate_object_properties(&obj(json!({"print_color_source": s}))).unwrap();
        validate_object_properties(&obj(json!({"print_color_source": s.to_uppercase()}))).unwrap();
    }
    for s in PRINT_WIDTH_SOURCES {
        validate_object_properties(&obj(json!({"print_width_source": s}))).unwrap();
        validate_object_properties(&obj(json!({"print_width_source": s.to_uppercase()}))).unwrap();
    }
    for s in LINETYPE_SOURCES {
        validate_object_properties(&obj(json!({"linetype_source": s}))).unwrap();
        validate_object_properties(&obj(json!({"linetype_source": s.to_uppercase()}))).unwrap();
    }

    // Cross-domain and bogus source strings are refused for each source field.
    let bad_display = ["", "display", "default", "specified", "bogus", "by_layer"];
    for bad in bad_display {
        let err = validate_object_properties(&obj(json!({"display_color_source": bad})))
            .expect_err("must refuse invalid display_color_source");
        assert!(err.contains("invalid display_color_source"), "{err}");
    }

    let bad_print_color = ["", "material", "default", "specified", "bogus"];
    for bad in bad_print_color {
        let err = validate_object_properties(&obj(json!({"print_color_source": bad})))
            .expect_err("must refuse invalid print_color_source");
        assert!(err.contains("invalid print_color_source"), "{err}");
    }

    let bad_print_width = ["", "display", "material", "specified", "bogus"];
    for bad in bad_print_width {
        let err = validate_object_properties(&obj(json!({"print_width_source": bad})))
            .expect_err("must refuse invalid print_width_source");
        assert!(err.contains("invalid print_width_source"), "{err}");
    }

    let bad_linetype = ["", "custom", "display", "default", "material", "bogus"];
    for bad in bad_linetype {
        let err = validate_object_properties(&obj(json!({"linetype_source": bad})))
            .expect_err("must refuse invalid linetype_source");
        assert!(err.contains("invalid linetype_source"), "{err}");
    }

    // Numeric domain checks.
    for valid_density in 0..=3 {
        validate_object_properties(&obj(json!({"isocurve_density": valid_density}))).unwrap();
    }
    for bad_density in [-1, 4, 99] {
        let err = validate_object_properties(&obj(json!({"isocurve_density": bad_density})))
            .expect_err("must refuse out-of-range isocurve_density");
        assert!(err.contains("isocurve_density"), "{err}");
    }
    assert!(validate_object_properties(&obj(json!({"linetype_scale": -0.01}))).is_err());
    assert!(validate_object_properties(&obj(json!({"print_width": -1.0}))).is_err());
    validate_object_properties(&obj(json!({"linetype_scale": 0.0, "print_width": 0.0}))).unwrap();
}

#[test]
fn capability_lookup_and_mapping_equality() {
    assert!(capability_for_field("nonexistent_field").is_err());
    let cap_layer = capability_for_field("layer").unwrap();
    assert!(cap_layer.available && cap_layer.persistent && cap_layer.reason.is_empty());
    let cap_dm = capability_for_field("display_mode").unwrap();
    assert!(!cap_dm.available && !cap_dm.persistent && cap_dm.reason == UNREPRESENTABLE_REASON);

    // Mappings compare by content regardless of key order; 1 == 1.0 numerically.
    let m1 = json!({"a": 1, "b": "x"});
    let m2 = json!({"b": "x", "a": 1.0});
    let agg = aggregate_values(&[m1, m2]);
    assert_eq!(agg.state, AggregateState::Same);
    assert_eq!(agg.first_index, Some(0));

    // NaN sentinel never equals itself (top-level or nested).
    let nan = json!({"__nonfinite__": "nan"});
    let neg_nan = json!({"__nonfinite__": "-NaN"});
    assert_eq!(
        aggregate_values(&[nan.clone(), nan.clone()]).state,
        AggregateState::Mixed
    );
    assert_eq!(
        aggregate_values(&[nan.clone(), neg_nan]).state,
        AggregateState::Mixed
    );
    assert_eq!(
        aggregate_values(&[json!([nan.clone()]), json!([nan])]).state,
        AggregateState::Mixed
    );
    // +inf equals +inf, and differs from -inf.
    let inf = json!({"__nonfinite__": "inf"});
    let neg_inf = json!({"__nonfinite__": "-inf"});
    assert_eq!(
        aggregate_values(&[inf.clone(), inf.clone()]).state,
        AggregateState::Same
    );
    assert_eq!(
        aggregate_values(&[inf, neg_inf]).state,
        AggregateState::Mixed
    );

    // Exact 64-bit integer precision above 2^53: 2^53 != 2^53 + 1.
    let two_53: i64 = 1i64 << 53;
    assert_eq!(
        aggregate_values(&[json!(two_53), json!(two_53 + 1)]).state,
        AggregateState::Mixed
    );
    assert_eq!(
        aggregate_values(&[json!(two_53 + 1), json!(two_53 as f64)]).state,
        AggregateState::Mixed
    );
    assert_eq!(
        aggregate_values(&[json!(two_53 + 1), json!(two_53 + 1)]).state,
        AggregateState::Same
    );

    // CAD-strict bool != int: [true, 1] aggregates to MIXED.
    assert_eq!(
        aggregate_values(&[json!(true), json!(1)]).state,
        AggregateState::Mixed
    );
}

#[test]
fn ffi_abi_and_maybe_uninit_roundtrip() {
    assert_eq!(narwhal_ui_object_properties_abi(), 1);

    let schema = call_ffi_json(OP_SCHEMA, b"");
    assert_eq!(schema["mixed"], MIXED);
    assert_eq!(schema["unavailable"], UNAVAILABLE);
    assert_eq!(schema["fields"].as_array().unwrap().len(), 21);

    let ok_val = call_ffi_json(OP_VALIDATE, br#"{"layer":"Default","print_width":0.5}"#);
    assert_eq!(ok_val["ok"], true);

    let bad_val = call_ffi_json(OP_VALIDATE, br#"{"display_color_source":"nope"}"#);
    assert_eq!(bad_val["ok"], false);
    assert!(bad_val["error"]
        .as_str()
        .unwrap()
        .contains("invalid display_color_source"));

    let cap_ok = call_ffi_json(OP_CAPABILITY, br#"{"field":"cast_shadows"}"#);
    assert_eq!(cap_ok["ok"], true);
    assert_eq!(cap_ok["available"], false);
    assert_eq!(cap_ok["persistent"], false);

    let cap_err = call_ffi_json(OP_CAPABILITY, br#"{"field":"no_such_field"}"#);
    assert_eq!(cap_err["ok"], false);
    assert_eq!(cap_err["key_error"], "no_such_field");

    let agg_vals = call_ffi_json(OP_AGGREGATE_VALUES, br#"{"values":["A","A"]}"#);
    assert_eq!(agg_vals["state"], "same");
    assert_eq!(agg_vals["value"], "A");

    let agg_sel = call_ffi_json(
        OP_AGGREGATE,
        br#"{"selection":[{"layer":"L1","cast_shadows":true},{"layer":"L2","cast_shadows":false}]}"#,
    );
    assert_eq!(agg_sel["ok"], true);
    assert_eq!(agg_sel["rows"]["layer"]["state"], MIXED);
    assert_eq!(agg_sel["rows"]["cast_shadows"]["state"], UNAVAILABLE);

    let agg_caps = call_ffi_json(OP_AGGREGATE_CAPABILITIES, br#"{"selection_len":0}"#);
    assert_eq!(agg_caps["ok"], true);
    assert_eq!(
        agg_caps["capabilities"]["layer"]["reason"],
        NO_SELECTED_OBJECT_REASON
    );
}

#[test]
fn ffi_rejects_null_short_overlap_invalid_utf8_and_bad_op() {
    let payload = br#"{"selection":[]}"#;
    let mut out_len: usize = 0;
    let mut out_buf = [0u8; 64];

    // Null out_len -> STATUS_INVALID.
    assert_eq!(
        unsafe {
            narwhal_ui_object_properties_call(
                OP_SCHEMA,
                std::ptr::null(),
                0,
                out_buf.as_mut_ptr(),
                out_buf.len(),
                std::ptr::null_mut(),
            )
        },
        STATUS_INVALID
    );

    // Null input with nonzero input_len -> STATUS_INVALID.
    assert_eq!(
        unsafe {
            narwhal_ui_object_properties_call(
                OP_VALIDATE,
                std::ptr::null(),
                4,
                out_buf.as_mut_ptr(),
                out_buf.len(),
                &mut out_len,
            )
        },
        STATUS_INVALID
    );

    // Null output with nonzero capacity -> STATUS_INVALID.
    assert_eq!(
        unsafe {
            narwhal_ui_object_properties_call(
                OP_SCHEMA,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                16,
                &mut out_len,
            )
        },
        STATUS_INVALID
    );

    // Short non-null buffer -> STATUS_SHORT and writes required size.
    let mut tiny = [MaybeUninit::<u8>::uninit(); 4];
    let mut req = MaybeUninit::<usize>::uninit();
    assert_eq!(
        unsafe {
            narwhal_ui_object_properties_call(
                OP_SCHEMA,
                std::ptr::null(),
                0,
                tiny.as_mut_ptr() as *mut u8,
                tiny.len(),
                req.as_mut_ptr(),
            )
        },
        STATUS_SHORT
    );
    assert!(unsafe { req.assume_init() } > 4);

    // Overlap: input and out_json alias same buffer -> STATUS_INVALID.
    let mut shared = [0u8; 64];
    shared[..payload.len()].copy_from_slice(payload);
    assert_eq!(
        unsafe {
            narwhal_ui_object_properties_call(
                OP_AGGREGATE,
                shared.as_ptr(),
                payload.len(),
                shared.as_mut_ptr(),
                shared.len(),
                &mut out_len,
            )
        },
        STATUS_INVALID
    );

    // Overlap: out_json overlaps out_len -> STATUS_INVALID.
    let mut len_slot: usize = 0;
    assert_eq!(
        unsafe {
            narwhal_ui_object_properties_call(
                OP_SCHEMA,
                std::ptr::null(),
                0,
                (&mut len_slot as *mut usize).cast::<u8>(),
                std::mem::size_of::<usize>(),
                &mut len_slot,
            )
        },
        STATUS_INVALID
    );

    // Overlap: input overlaps out_len -> STATUS_INVALID.
    let mut in_len_slot: usize = 0;
    assert_eq!(
        unsafe {
            narwhal_ui_object_properties_call(
                OP_VALIDATE,
                (&in_len_slot as *const usize).cast::<u8>(),
                std::mem::size_of::<usize>(),
                out_buf.as_mut_ptr(),
                out_buf.len(),
                &mut in_len_slot,
            )
        },
        STATUS_INVALID
    );

    // Invalid UTF-8 input -> STATUS_INVALID.
    let bad_utf8 = [0xffu8, 0xfe, 0xfd];
    assert_eq!(
        unsafe {
            narwhal_ui_object_properties_call(
                OP_VALIDATE,
                bad_utf8.as_ptr(),
                bad_utf8.len(),
                out_buf.as_mut_ptr(),
                out_buf.len(),
                &mut out_len,
            )
        },
        STATUS_INVALID
    );

    // Malformed JSON -> STATUS_INVALID.
    let bad_json = b"{not valid json";
    assert_eq!(
        unsafe {
            narwhal_ui_object_properties_call(
                OP_VALIDATE,
                bad_json.as_ptr(),
                bad_json.len(),
                out_buf.as_mut_ptr(),
                out_buf.len(),
                &mut out_len,
            )
        },
        STATUS_INVALID
    );

    // Unknown op -> STATUS_INVALID.
    assert_eq!(
        unsafe {
            narwhal_ui_object_properties_call(
                99,
                std::ptr::null(),
                0,
                out_buf.as_mut_ptr(),
                out_buf.len(),
                &mut out_len,
            )
        },
        STATUS_INVALID
    );
}
