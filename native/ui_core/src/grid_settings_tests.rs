use crate::grid_settings::{
    ApplyTo, GridSettings, GridSettingsStore, ACTIVE, ALL, MAX_GRID_LINE_COUNT,
};
use crate::grid_settings_ffi::{
    narwhal_ui_grid_settings_abi, narwhal_ui_grid_settings_call, narwhal_ui_grid_settings_create,
    narwhal_ui_grid_settings_destroy, OP_APPLICATION_PLAN, OP_DEFAULTS, OP_FROM_DICT,
    OP_STORE_APPLY, OP_STORE_APPLY_SNAP_SPACING, OP_STORE_GET_ACTIVE, OP_STORE_INIT,
    OP_STORE_SETTINGS_FOR, OP_STORE_SET_ACTIVE, OP_STORE_SNAPSHOT, OP_STORE_SYNC_VIEWPORTS,
    OP_STORE_UNDO, OP_STORE_UNDO_COUNT, OP_STORE_VIEWPORT_IDS, OP_VALIDATE, STATUS_ERR_ARG,
    STATUS_ERR_HANDLE, STATUS_ERR_SHORT, STATUS_OK,
};
use serde_json::{json, Value};
use std::mem::MaybeUninit;

fn ffi_call_json(handle: u64, op: u32, payload: &Value) -> Value {
    let raw = serde_json::to_vec(payload).expect("serialize payload");
    let mut buf = [MaybeUninit::<u8>::uninit(); 16384];
    let mut req: usize = usize::MAX;
    let st = unsafe {
        narwhal_ui_grid_settings_call(
            handle,
            op,
            raw.as_ptr(),
            raw.len(),
            buf.as_mut_ptr().cast::<u8>(),
            buf.len(),
            &mut req,
        )
    };
    assert_eq!(st, STATUS_OK, "op {op} failed with status {st}");
    assert!(req > 0 && req <= buf.len());
    let initialized = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), req) };
    serde_json::from_slice(initialized).expect("valid UTF-8 JSON output")
}

#[test]
fn defaults_and_boundary_line_count() {
    assert_eq!(MAX_GRID_LINE_COUNT, 100_000);
    let d = GridSettings::default();
    assert_eq!(d.snap_spacing, 1.0);
    assert_eq!(d.minor_spacing, 1.0);
    assert_eq!(d.major_interval, 10);
    assert_eq!(d.grid_line_count, 200);
    assert!(d.show_grid);
    assert!(d.show_grid_axes);
    assert!(d.show_world_axes);
    assert_eq!(d.apply_to, ApplyTo::Active);

    // Exact upper boundary 100_000 accepted; 100_001 refused.
    let at_max = GridSettings::new(1.0, 1.0, 10, 100_000, true, true, true, ApplyTo::Active);
    assert!(at_max.is_ok());
    assert_eq!(at_max.unwrap().grid_line_count, 100_000);

    let over_max = GridSettings::new(1.0, 1.0, 10, 100_001, true, true, true, ApplyTo::Active);
    assert!(over_max.is_err());
    assert!(over_max
        .unwrap_err()
        .message()
        .contains("grid_line_count must be between 1 and"));
}

#[test]
fn rejects_invalid_spacings_counts_booleans_and_scope() {
    for bad in [0.0, -0.5, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let e1 = GridSettings::new(bad, 1.0, 10, 200, true, true, true, ApplyTo::Active);
        assert!(e1.is_err(), "snap_spacing {bad:?} must fail");
        assert!(e1
            .unwrap_err()
            .message()
            .contains("snap_spacing must be a positive finite number"));

        let e2 = GridSettings::new(1.0, bad, 10, 200, true, true, true, ApplyTo::Active);
        assert!(e2.is_err(), "minor_spacing {bad:?} must fail");
        assert!(e2
            .unwrap_err()
            .message()
            .contains("minor_spacing must be a positive finite number"));
    }

    let e_major = GridSettings::new(1.0, 1.0, 0, 200, true, true, true, ApplyTo::Active);
    assert_eq!(
        e_major.unwrap_err().message(),
        "major_interval must be a positive integer"
    );

    let e_count = GridSettings::new(1.0, 1.0, 10, 0, true, true, true, ApplyTo::Active);
    assert_eq!(
        e_count.unwrap_err().message(),
        "grid_line_count must be a positive integer"
    );

    for bad_scope in ["", "both", "ACTIVE", "All", "ActiveViewport"] {
        let e_scope = ApplyTo::parse(bad_scope);
        assert_eq!(
            e_scope.unwrap_err().message(),
            "apply_to must be exactly 'active' or 'all'"
        );
    }
    assert_eq!(ApplyTo::parse(ACTIVE).unwrap(), ApplyTo::Active);
    assert_eq!(ApplyTo::parse(ALL).unwrap(), ApplyTo::All);

    // JSON-level strict type rejections (bool for number, float for int, int for bool, non-str for apply_to)
    let mut base = GridSettings::default().to_dict();
    base["snap_spacing"] = json!(true);
    assert!(GridSettings::from_dict_value(&base).is_err());

    let mut base = GridSettings::default().to_dict();
    base["major_interval"] = json!(10.0);
    assert!(GridSettings::from_dict_value(&base).is_err());

    let mut base = GridSettings::default().to_dict();
    base["major_interval"] = json!(-5);
    assert!(GridSettings::from_dict_value(&base).is_err());

    let mut base = GridSettings::default().to_dict();
    base["grid_line_count"] = json!(100_001);
    assert!(GridSettings::from_dict_value(&base).is_err());

    let mut base = GridSettings::default().to_dict();
    base["show_grid"] = json!(1);
    assert_eq!(
        GridSettings::from_dict_value(&base).unwrap_err().message(),
        "show_grid must be exactly True or False"
    );

    let mut base = GridSettings::default().to_dict();
    base["show_grid_axes"] = json!("true");
    assert_eq!(
        GridSettings::from_dict_value(&base).unwrap_err().message(),
        "show_grid_axes must be exactly True or False"
    );

    let mut base = GridSettings::default().to_dict();
    base["show_world_axes"] = json!(0);
    assert_eq!(
        GridSettings::from_dict_value(&base).unwrap_err().message(),
        "show_world_axes must be exactly True or False"
    );

    let mut base = GridSettings::default().to_dict();
    base["apply_to"] = json!(123);
    assert_eq!(
        GridSettings::from_dict_value(&base).unwrap_err().message(),
        "apply_to must be exactly 'active' or 'all'"
    );
}

#[test]
fn to_dict_and_from_dict_roundtrip_and_mapping_errors() {
    let custom = GridSettings::new(0.25, 2.5, 5, 500, false, true, false, ApplyTo::All).unwrap();
    let d = custom.to_dict();
    let restored = GridSettings::from_dict_value(&d).unwrap();
    assert_eq!(restored, custom);

    assert_eq!(
        GridSettings::from_dict_value(&json!([1, 2, 3]))
            .unwrap_err()
            .message(),
        "grid settings must be restored from a mapping"
    );

    let mut missing_and_extra = d.clone();
    missing_and_extra
        .as_object_mut()
        .unwrap()
        .remove("snap_spacing");
    missing_and_extra
        .as_object_mut()
        .unwrap()
        .insert("bogus".into(), json!(1));
    assert_eq!(
        GridSettings::from_dict_value(&missing_and_extra)
            .unwrap_err()
            .message(),
        "invalid grid settings mapping: missing snap_spacing; unknown bogus"
    );
}

#[test]
fn application_plan_active_all_and_duplicates() {
    let vps = vec!["Top".into(), "Front".into(), "Perspective".into()];
    let active_cfg = GridSettings::default();
    let plan = active_cfg
        .application_plan(&vps, Some("Perspective"))
        .unwrap();
    assert_eq!(plan, vec![("Perspective".into(), active_cfg)]);

    assert_eq!(
        active_cfg
            .application_plan(&vps, None)
            .unwrap_err()
            .message(),
        "active viewport ID is required for active scope"
    );
    assert_eq!(
        active_cfg
            .application_plan(&vps, Some("Right"))
            .unwrap_err()
            .message(),
        "active viewport ID is not in viewport_ids"
    );

    let all_cfg = GridSettings::new(2.0, 2.0, 4, 100, true, false, true, ApplyTo::All).unwrap();
    let all_plan = all_cfg.application_plan(&vps, None).unwrap();
    assert_eq!(
        all_plan,
        vec![
            ("Top".into(), all_cfg),
            ("Front".into(), all_cfg),
            ("Perspective".into(), all_cfg),
        ]
    );

    let dup_vps = vec!["Top".into(), "Top".into()];
    assert_eq!(
        all_cfg
            .application_plan(&dup_vps, None)
            .unwrap_err()
            .message(),
        "viewport_ids must contain unique IDs"
    );
}

#[test]
fn store_apply_active_vs_all_snap_spacing_and_undo() {
    let d = GridSettings::default();
    let mut store = GridSettingsStore::new(
        vec![("Top".into(), d), ("Front".into(), d), ("Persp".into(), d)],
        Some("Persp".into()),
    )
    .unwrap();
    assert_eq!(store.active_viewport_id(), "Persp");
    assert_eq!(store.viewport_ids(), &["Top", "Front", "Persp"]);
    assert_eq!(store.undo_count(), 0);
    assert!(!store.undo());

    // Apply ACTIVE: only Persp changes.
    let active_s = GridSettings::new(0.5, 2.0, 5, 100, true, false, true, ApplyTo::Active).unwrap();
    let changed = store.apply(active_s).unwrap();
    assert_eq!(changed, vec!["Persp".to_string()]);
    assert_eq!(store.settings_for("Persp").unwrap(), active_s);
    assert_eq!(store.settings_for("Top").unwrap(), d);
    assert_eq!(store.settings_for("Front").unwrap(), d);
    assert_eq!(store.undo_count(), 1);

    // Re-applying identical settings is a no-op and does not add an undo entry.
    assert!(store.apply(active_s).unwrap().is_empty());
    assert_eq!(store.undo_count(), 1);

    // Apply ALL: all three viewports change.
    let all_s = GridSettings::new(3.0, 3.0, 10, 50, false, true, false, ApplyTo::All).unwrap();
    let changed_all = store.apply(all_s).unwrap();
    assert_eq!(
        changed_all,
        vec!["Top".to_string(), "Front".to_string(), "Persp".to_string()]
    );
    for id in ["Top", "Front", "Persp"] {
        assert_eq!(store.settings_for(id).unwrap(), all_s);
    }
    assert_eq!(store.undo_count(), 2);

    // apply_snap_spacing ACTIVE: changes only Persp's snap_spacing and apply_to.
    let snap_changed = store.apply_snap_spacing(0.25, ApplyTo::Active).unwrap();
    assert_eq!(snap_changed, vec!["Persp".to_string()]);
    let persp_after = store.settings_for("Persp").unwrap();
    assert_eq!(persp_after.snap_spacing, 0.25);
    assert_eq!(persp_after.minor_spacing, 3.0);
    assert_eq!(persp_after.apply_to, ApplyTo::Active);
    assert_eq!(store.settings_for("Top").unwrap().snap_spacing, 3.0);
    assert_eq!(store.undo_count(), 3);

    // apply_snap_spacing ALL: changes all whose snap_spacing != 0.5.
    let snap_all = store.apply_snap_spacing(0.5, ApplyTo::All).unwrap();
    assert_eq!(
        snap_all,
        vec!["Top".to_string(), "Front".to_string(), "Persp".to_string()]
    );
    assert_eq!(store.undo_count(), 4);

    // Undo restores step-by-step.
    assert!(store.undo());
    assert_eq!(store.settings_for("Top").unwrap().snap_spacing, 3.0);
    assert_eq!(store.settings_for("Persp").unwrap().snap_spacing, 0.25);
    assert!(store.undo());
    assert_eq!(store.settings_for("Persp").unwrap(), all_s);
    assert!(store.undo());
    assert_eq!(store.settings_for("Persp").unwrap(), active_s);
    assert_eq!(store.settings_for("Top").unwrap(), d);
    assert!(store.undo());
    assert_eq!(store.settings_for("Persp").unwrap(), d);
    assert!(!store.undo());
}

#[test]
fn store_sync_viewports_preserves_survivors_defaults_new_and_prunes_removed() {
    let custom_top =
        GridSettings::new(0.5, 4.0, 8, 300, true, false, true, ApplyTo::Active).unwrap();
    let custom_front =
        GridSettings::new(2.0, 2.0, 5, 150, false, true, false, ApplyTo::Active).unwrap();
    let mut store = GridSettingsStore::new(
        vec![("Top".into(), custom_top), ("Front".into(), custom_front)],
        Some("Front".into()),
    )
    .unwrap();

    // Sync: Top survives, Front is pruned, Right is new. Active ("Front") was removed -> falls back to "Top".
    store
        .sync_viewports(&["Top".into(), "Right".into()], None)
        .unwrap();
    assert_eq!(store.viewport_ids(), &["Top", "Right"]);
    assert_eq!(store.active_viewport_id(), "Top");
    assert_eq!(store.settings_for("Top").unwrap(), custom_top);
    assert_eq!(
        store.settings_for("Right").unwrap(),
        GridSettings::default()
    );
    assert!(store.settings_for("Front").is_err());

    // Invalid sync_viewports (empty or duplicate) leaves store untouched.
    assert!(store.sync_viewports(&[], None).is_err());
    assert!(store
        .sync_viewports(&["Top".into(), "Top".into()], Some("Top"))
        .is_err());
    assert_eq!(store.viewport_ids(), &["Top", "Right"]);
    assert_eq!(store.settings_for("Top").unwrap(), custom_top);
}

#[test]
fn ffi_roundtrip_and_safety_checks() {
    assert_eq!(narwhal_ui_grid_settings_abi(), 1);

    // 1. Stateless ops with MaybeUninit buffer
    let defs = ffi_call_json(0, OP_DEFAULTS, &json!({}));
    assert_eq!(defs["ok"], json!(true));
    assert_eq!(defs["max_grid_line_count"], json!(100_000));

    let ok_val = ffi_call_json(0, OP_VALIDATE, &GridSettings::default().to_dict());
    assert_eq!(ok_val["ok"], json!(true));

    let mut bad_max = GridSettings::default().to_dict();
    bad_max["grid_line_count"] = json!(100_001);
    let bad_val = ffi_call_json(0, OP_VALIDATE, &bad_max);
    assert_eq!(bad_val["ok"], json!(false));

    let from_d = ffi_call_json(
        0,
        OP_FROM_DICT,
        &json!({ "values": GridSettings::default().to_dict() }),
    );
    assert_eq!(from_d["ok"], json!(true));

    let plan = ffi_call_json(
        0,
        OP_APPLICATION_PLAN,
        &json!({
            "settings": GridSettings::default().to_dict(),
            "viewport_ids": ["a", "b"],
            "active_viewport_id": "b",
        }),
    );
    assert_eq!(plan["ok"], json!(true));
    assert_eq!(plan["plan"].as_array().unwrap().len(), 1);
    assert_eq!(plan["plan"][0][0], json!("b"));

    // 2. Stateful store handle lifecycle
    let mut handle: u64 = 0;
    assert_eq!(
        unsafe { narwhal_ui_grid_settings_create(&mut handle) },
        STATUS_OK
    );
    assert_ne!(handle, 0);

    // Calling store op before init returns ERR_ARG
    let mut out = [MaybeUninit::<u8>::uninit(); 256];
    let mut req: usize = 99;
    assert_eq!(
        unsafe {
            narwhal_ui_grid_settings_call(
                handle,
                OP_STORE_VIEWPORT_IDS,
                std::ptr::null(),
                0,
                out.as_mut_ptr().cast::<u8>(),
                out.len(),
                &mut req,
            )
        },
        STATUS_ERR_ARG
    );

    let init_resp = ffi_call_json(
        handle,
        OP_STORE_INIT,
        &json!({
            "entries": [
                ["v0", GridSettings::default().to_dict()],
                ["v1", GridSettings::default().to_dict()],
            ],
            "active_viewport_id": "v1",
        }),
    );
    assert_eq!(init_resp["ok"], json!(true));
    assert_eq!(init_resp["active_viewport_id"], json!("v1"));

    assert_eq!(
        ffi_call_json(handle, OP_STORE_VIEWPORT_IDS, &json!({}))["viewport_ids"],
        json!(["v0", "v1"])
    );
    assert_eq!(
        ffi_call_json(handle, OP_STORE_GET_ACTIVE, &json!({}))["active_viewport_id"],
        json!("v1")
    );
    assert_eq!(
        ffi_call_json(
            handle,
            OP_STORE_SET_ACTIVE,
            &json!({ "active_viewport_id": "v0" })
        )["active_viewport_id"],
        json!("v0")
    );

    let mut updated = GridSettings::default().to_dict();
    updated["minor_spacing"] = json!(5.0);
    let apply_resp = ffi_call_json(handle, OP_STORE_APPLY, &json!({ "settings": updated }));
    assert_eq!(apply_resp["changed"], json!(["v0"]));
    assert_eq!(
        ffi_call_json(
            handle,
            OP_STORE_SETTINGS_FOR,
            &json!({ "viewport_id": "v0" })
        )["settings"]["minor_spacing"],
        json!(5.0)
    );
    assert_eq!(
        ffi_call_json(handle, OP_STORE_SNAPSHOT, &json!({}))["entries"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        ffi_call_json(handle, OP_STORE_UNDO_COUNT, &json!({}))["undo_count"],
        json!(1)
    );

    let snap_resp = ffi_call_json(
        handle,
        OP_STORE_APPLY_SNAP_SPACING,
        &json!({ "spacing": 0.5, "apply_to": "all" }),
    );
    assert_eq!(snap_resp["changed"], json!(["v0", "v1"]));

    let sync_resp = ffi_call_json(
        handle,
        OP_STORE_SYNC_VIEWPORTS,
        &json!({ "viewport_ids": ["v0", "v2"], "active_viewport_id": "v2" }),
    );
    assert_eq!(sync_resp["viewport_ids"], json!(["v0", "v2"]));
    assert_eq!(sync_resp["active_viewport_id"], json!("v2"));

    assert_eq!(
        ffi_call_json(handle, OP_STORE_UNDO, &json!({}))["undone"],
        json!(true)
    );

    // 3. Short-capacity test: must return STATUS_ERR_SHORT, write exact needed bytes,
    // and NOT mutate state (undo_count stays 1).
    let undo_before = ffi_call_json(handle, OP_STORE_UNDO_COUNT, &json!({}))["undo_count"]
        .as_u64()
        .unwrap();
    let mut tiny = [MaybeUninit::<u8>::uninit(); 4];
    let mut needed: usize = 0;
    let st_short = unsafe {
        narwhal_ui_grid_settings_call(
            handle,
            OP_STORE_UNDO,
            std::ptr::null(),
            0,
            tiny.as_mut_ptr().cast::<u8>(),
            tiny.len(),
            &mut needed,
        )
    };
    assert_eq!(st_short, STATUS_ERR_SHORT);
    assert!(needed > tiny.len());
    let undo_after = ffi_call_json(handle, OP_STORE_UNDO_COUNT, &json!({}))["undo_count"]
        .as_u64()
        .unwrap();
    assert_eq!(undo_before, undo_after, "ERR_SHORT must not mutate store");

    // 4. Null pointer, overlap, invalid UTF-8, invalid JSON, unknown op, bad handle tests.
    assert_eq!(
        unsafe { narwhal_ui_grid_settings_create(std::ptr::null_mut()) },
        STATUS_ERR_ARG
    );
    assert_eq!(narwhal_ui_grid_settings_destroy(0), STATUS_ERR_HANDLE);
    assert_eq!(
        unsafe {
            narwhal_ui_grid_settings_call(
                0,
                OP_DEFAULTS,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(
        unsafe {
            narwhal_ui_grid_settings_call(
                0,
                OP_DEFAULTS,
                std::ptr::null(),
                5,
                std::ptr::null_mut(),
                0,
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(
        unsafe {
            narwhal_ui_grid_settings_call(
                0,
                OP_DEFAULTS,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                5,
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );

    // Overlap: input == output
    let mut shared = *b"{}              ";
    assert_eq!(
        unsafe {
            narwhal_ui_grid_settings_call(
                0,
                OP_DEFAULTS,
                shared.as_ptr(),
                2,
                shared.as_mut_ptr(),
                shared.len(),
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );

    // Overlap: output overlaps required
    let mut req_val: usize = 0;
    assert_eq!(
        unsafe {
            narwhal_ui_grid_settings_call(
                0,
                OP_DEFAULTS,
                std::ptr::null(),
                0,
                (&mut req_val as *mut usize).cast::<u8>(),
                std::mem::size_of::<usize>(),
                &mut req_val,
            )
        },
        STATUS_ERR_ARG
    );

    // Overlap: input overlaps required
    assert_eq!(
        unsafe {
            narwhal_ui_grid_settings_call(
                0,
                OP_DEFAULTS,
                (&req_val as *const usize).cast::<u8>(),
                2,
                out.as_mut_ptr().cast::<u8>(),
                out.len(),
                &mut req_val,
            )
        },
        STATUS_ERR_ARG
    );

    // Invalid UTF-8
    let bad_utf8 = [0xffu8, 0xfe];
    assert_eq!(
        unsafe {
            narwhal_ui_grid_settings_call(
                0,
                OP_DEFAULTS,
                bad_utf8.as_ptr(),
                bad_utf8.len(),
                out.as_mut_ptr().cast::<u8>(),
                out.len(),
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );

    // Invalid JSON
    let bad_json = b"{not json";
    assert_eq!(
        unsafe {
            narwhal_ui_grid_settings_call(
                0,
                OP_DEFAULTS,
                bad_json.as_ptr(),
                bad_json.len(),
                out.as_mut_ptr().cast::<u8>(),
                out.len(),
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );

    // Non-object JSON
    let arr_json = b"[1,2,3]";
    assert_eq!(
        unsafe {
            narwhal_ui_grid_settings_call(
                0,
                OP_DEFAULTS,
                arr_json.as_ptr(),
                arr_json.len(),
                out.as_mut_ptr().cast::<u8>(),
                out.len(),
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );

    // Unknown op
    assert_eq!(
        unsafe {
            narwhal_ui_grid_settings_call(
                0,
                999,
                std::ptr::null(),
                0,
                out.as_mut_ptr().cast::<u8>(),
                out.len(),
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );

    // Mismatched handle (nonzero for stateless, zero for stateful)
    assert_eq!(
        unsafe {
            narwhal_ui_grid_settings_call(
                handle,
                OP_DEFAULTS,
                std::ptr::null(),
                0,
                out.as_mut_ptr().cast::<u8>(),
                out.len(),
                &mut needed,
            )
        },
        STATUS_ERR_HANDLE
    );
    assert_eq!(
        unsafe {
            narwhal_ui_grid_settings_call(
                0,
                OP_STORE_VIEWPORT_IDS,
                std::ptr::null(),
                0,
                out.as_mut_ptr().cast::<u8>(),
                out.len(),
                &mut needed,
            )
        },
        STATUS_ERR_HANDLE
    );

    // Destroy handle, then double-destroy fails with ERR_HANDLE
    assert_eq!(narwhal_ui_grid_settings_destroy(handle), STATUS_OK);
    assert_eq!(narwhal_ui_grid_settings_destroy(handle), STATUS_ERR_HANDLE);
}
