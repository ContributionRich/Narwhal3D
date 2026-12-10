//! Hand-derived unit tests, pre-retirement parity trace verification, and
//! `MaybeUninit` FFI soundness tests for `keymap_policy` (#366).

use crate::keymap_policy::{
    classify_item, is_claimed_key_combo, tables_json, ItemDescriptor, CTRL_WHEEL_ZOOM_KEYS,
    MOD_ALT, MOD_ANY, MOD_CTRL, MOD_OSKEY, MOD_SHIFT, NAV_MODIFIERS, REASON_COMPETING_DESTRUCTIVE,
    REASON_COMPETING_DOCUMENT_BYPASS, REASON_COMPETING_LETTER, REASON_COMPETING_RMB, REASON_NONE,
    SHORTCUTS, SUPPRESS_TARGET_KEYMAPS,
};
use crate::keymap_policy_ffi::{
    narwhal_ui_keymap_policy_abi, narwhal_ui_keymap_policy_eval_v1,
    narwhal_ui_keymap_policy_tables_v1, KeymapItemDesc, KeymapSuppressMatch, STATUS_INVALID,
    STATUS_OK, STATUS_SHORT,
};
use serde_json::Value;
use std::mem::MaybeUninit;

fn item<'a>(
    keymap_name: &'a str,
    idname: &'a str,
    map_type: &'a str,
    key_type: &'a str,
    value: &'a str,
    mods: u32,
) -> ItemDescriptor<'a> {
    ItemDescriptor {
        keymap_name,
        idname,
        map_type,
        key_type,
        value,
        mods,
    }
}

fn pack_items(items: &[ItemDescriptor<'_>]) -> (Vec<KeymapItemDesc>, Vec<u8>) {
    let mut arena = Vec::new();
    let mut out = Vec::with_capacity(items.len());
    let mut push_str = |s: &str| -> (u32, u32) {
        let off = arena.len() as u32;
        arena.extend_from_slice(s.as_bytes());
        (off, s.len() as u32)
    };
    for it in items {
        let (keymap_off, keymap_len) = push_str(it.keymap_name);
        let (idname_off, idname_len) = push_str(it.idname);
        let (map_type_off, map_type_len) = push_str(it.map_type);
        let (key_type_off, key_type_len) = push_str(it.key_type);
        let (value_off, value_len) = push_str(it.value);
        out.push(KeymapItemDesc {
            keymap_off,
            keymap_len,
            idname_off,
            idname_len,
            map_type_off,
            map_type_len,
            key_type_off,
            key_type_len,
            value_off,
            value_len,
            mods: it.mods,
            reserved: 0,
        });
    }
    (out, arena)
}

#[test]
fn hand_derived_letter_and_shift_letter_rules() {
    // Bare and Shift+letter in Blender keymaps compete with command-line typing.
    assert_eq!(
        classify_item(&item(
            "Object Mode",
            "transform.translate",
            "KEYBOARD",
            "G",
            "PRESS",
            0
        )),
        REASON_COMPETING_LETTER
    );
    assert_eq!(
        classify_item(&item(
            "Object Mode",
            "object.duplicate_move",
            "KEYBOARD",
            "D",
            "PRESS",
            MOD_SHIFT
        )),
        REASON_COMPETING_LETTER
    );
    // Narwhal's own begin_typing is never suppressed.
    assert_eq!(
        classify_item(&item(
            "3D View",
            "narwhal.begin_typing",
            "KEYBOARD",
            "G",
            "PRESS",
            0
        )),
        REASON_NONE
    );
    // Ctrl/Alt/OS modifiers exclude the letter rule (unless caught by document bypass).
    assert_eq!(
        classify_item(&item(
            "Object Mode",
            "wm.save_mainfile",
            "KEYBOARD",
            "S",
            "PRESS",
            MOD_CTRL
        )),
        REASON_NONE
    );
    assert_eq!(
        classify_item(&item(
            "Object Mode",
            "wm.call_menu",
            "KEYBOARD",
            "Q",
            "PRESS",
            MOD_ALT
        )),
        REASON_NONE
    );
    assert_eq!(
        classify_item(&item(
            "Object Mode",
            "wm.call_menu",
            "KEYBOARD",
            "A",
            "PRESS",
            MOD_OSKEY
        )),
        REASON_NONE
    );
    // Non-letters (digits, numpad, F-keys) are not competing letters.
    assert_eq!(
        classify_item(&item(
            "3D View",
            "view3d.view_axis",
            "KEYBOARD",
            "NUMPAD_1",
            "PRESS",
            0
        )),
        REASON_NONE
    );
}

#[test]
fn hand_derived_destructive_and_document_bypass_rules() {
    // DEL and BACK_SPACE without Ctrl/Alt/OS are competing destructive keys.
    assert_eq!(
        classify_item(&item(
            "Object Mode",
            "object.delete",
            "KEYBOARD",
            "DEL",
            "PRESS",
            0
        )),
        REASON_COMPETING_DESTRUCTIVE
    );
    assert_eq!(
        classify_item(&item(
            "Object Mode",
            "object.delete",
            "KEYBOARD",
            "BACK_SPACE",
            "PRESS",
            MOD_SHIFT
        )),
        REASON_COMPETING_DESTRUCTIVE
    );
    // Application's own DEL binding is preserved.
    assert_eq!(
        classify_item(&item(
            "3D View",
            "narwhal.run_command",
            "KEYBOARD",
            "DEL",
            "PRESS",
            0
        )),
        REASON_NONE
    );
    // Explicit document bypass operators are suppressed even on claimed key combos (Ctrl+C/V/J).
    assert_eq!(
        classify_item(&item(
            "3D View",
            "view3d.copybuffer",
            "KEYBOARD",
            "C",
            "PRESS",
            MOD_CTRL
        )),
        REASON_COMPETING_DOCUMENT_BYPASS
    );
    assert_eq!(
        classify_item(&item(
            "3D View",
            "view3d.pastebuffer",
            "KEYBOARD",
            "V",
            "PRESS",
            MOD_CTRL
        )),
        REASON_COMPETING_DOCUMENT_BYPASS
    );
    assert_eq!(
        classify_item(&item(
            "Object Mode",
            "object.join",
            "KEYBOARD",
            "J",
            "PRESS",
            MOD_CTRL
        )),
        REASON_COMPETING_DOCUMENT_BYPASS
    );
    // Mutator prefixes (Alt+G/R/S, Ctrl+M) are suppressed in target keymaps.
    assert_eq!(
        classify_item(&item(
            "Object Mode",
            "object.location_clear",
            "KEYBOARD",
            "G",
            "PRESS",
            MOD_ALT
        )),
        REASON_COMPETING_DOCUMENT_BYPASS
    );
    assert_eq!(
        classify_item(&item(
            "Object Mode",
            "transform.mirror",
            "KEYBOARD",
            "M",
            "PRESS",
            MOD_CTRL
        )),
        REASON_COMPETING_DOCUMENT_BYPASS
    );
    // Safe mutator prefixes stay active.
    assert_eq!(
        classify_item(&item(
            "Object Mode",
            "object.select_all",
            "KEYBOARD",
            "A",
            "PRESS",
            MOD_CTRL
        )),
        REASON_NONE
    );
    assert_eq!(
        classify_item(&item(
            "Object Non-modal",
            "object.editmode_toggle",
            "KEYBOARD",
            "TAB",
            "PRESS",
            0
        )),
        REASON_NONE
    );
    // Non-explicit mutator on a claimed combo (Ctrl+S, Ctrl+Shift+Z) is excused.
    assert!(is_claimed_key_combo("S", MOD_CTRL));
    assert!(is_claimed_key_combo("Z", MOD_CTRL | MOD_SHIFT));
    assert_eq!(
        classify_item(&item(
            "Object Mode",
            "object.custom_op",
            "KEYBOARD",
            "S",
            "PRESS",
            MOD_CTRL
        )),
        REASON_NONE
    );
    // Non-target keymaps (Armature, Mesh, Node Editor) are out of scope for document bypass.
    assert_eq!(
        classify_item(&item(
            "Mesh",
            "mesh.delete",
            "KEYBOARD",
            "X",
            "PRESS",
            MOD_CTRL
        )),
        REASON_NONE
    );
    assert_eq!(
        classify_item(&item(
            "Armature",
            "object.join",
            "KEYBOARD",
            "J",
            "PRESS",
            MOD_CTRL
        )),
        REASON_NONE
    );
}

#[test]
fn hand_derived_rmb_rules() {
    assert_eq!(
        classify_item(&item(
            "Object Mode",
            "wm.call_menu",
            "MOUSE",
            "RIGHTMOUSE",
            "PRESS",
            0
        )),
        REASON_COMPETING_RMB
    );
    assert_eq!(
        classify_item(&item(
            "3D View",
            "transform.translate",
            "MOUSE",
            "RIGHTMOUSE",
            "CLICK_DRAG",
            MOD_SHIFT
        )),
        REASON_COMPETING_RMB
    );
    assert_eq!(
        classify_item(&item(
            "3D View",
            "view3d.select_lasso",
            "MOUSE",
            "RIGHTMOUSE",
            "CLICK_DRAG",
            MOD_CTRL
        )),
        REASON_COMPETING_RMB
    );
    // Wrong keymap or wrong map_type does not match RMB competitor.
    assert_eq!(
        classify_item(&item(
            "3D View",
            "wm.call_menu",
            "MOUSE",
            "RIGHTMOUSE",
            "PRESS",
            0
        )),
        REASON_NONE
    );
    assert_eq!(
        classify_item(&item(
            "3D View",
            "view3d.cursor3d",
            "KEYBOARD",
            "RIGHTMOUSE",
            "PRESS",
            MOD_SHIFT
        )),
        REASON_NONE
    );
    assert_eq!(
        classify_item(&item(
            "3D View",
            "narwhal.navigate",
            "MOUSE",
            "RIGHTMOUSE",
            "PRESS",
            0
        )),
        REASON_NONE
    );
}

#[test]
fn table_counts_and_shapes_match_contract() {
    assert_eq!(SHORTCUTS.len(), 25);
    assert_eq!(NAV_MODIFIERS.len(), 8);
    assert_eq!(CTRL_WHEEL_ZOOM_KEYS.len(), 2);
    assert_eq!(
        SUPPRESS_TARGET_KEYMAPS,
        &["Object Mode", "3D View", "Object Non-modal"]
    );

    let parsed: Value = serde_json::from_str(tables_json()).expect("valid tables json");
    assert_eq!(parsed["shortcuts"].as_array().unwrap().len(), 25);
    assert_eq!(parsed["typeable"].as_array().unwrap().len(), 26);
    assert_eq!(parsed["typeable_upper"].as_array().unwrap().len(), 26);
    assert_eq!(parsed["nav_modifiers"].as_array().unwrap().len(), 8);
    assert_eq!(parsed["ctrl_wheel_zoom_keys"].as_array().unwrap().len(), 2);
    assert_eq!(
        parsed["suppress_target_keymaps"].as_array().unwrap().len(),
        3
    );
}

#[test]
fn frozen_pre_retirement_python_trace_parity() {
    let raw = include_str!("../tests/data/keymap_policy_trace.json");
    let trace: Value = serde_json::from_str(raw).expect("valid trace fixture");

    // Verify exported tables match the pre-retirement Python tables.
    let tables: Value = serde_json::from_str(tables_json()).expect("valid tables json");
    assert_eq!(tables["typeable"], trace["typeable"]);
    assert_eq!(tables["typeable_upper"], trace["typeable_upper"]);
    assert_eq!(
        tables["ctrl_wheel_zoom_keys"],
        trace["ctrl_wheel_zoom_keys"]
    );
    assert_eq!(
        tables["suppress_target_keymaps"],
        trace["suppress_target_keymaps"]
    );

    let trace_shortcuts = trace["shortcuts"].as_array().unwrap();
    assert_eq!(trace_shortcuts.len(), SHORTCUTS.len());
    for (spec, expected) in SHORTCUTS.iter().zip(trace_shortcuts.iter()) {
        let row = expected.as_array().unwrap();
        assert_eq!(spec.keymap_name, row[0].as_str().unwrap());
        assert_eq!(spec.space_type, row[1].as_str().unwrap());
        assert_eq!(spec.key, row[2].as_str().unwrap());
        let mods = row[3].as_array().unwrap();
        let expected_mods = (if mods[0].as_bool().unwrap() {
            MOD_CTRL
        } else {
            0
        }) | (if mods[1].as_bool().unwrap() {
            MOD_SHIFT
        } else {
            0
        }) | (if mods[2].as_bool().unwrap() {
            MOD_ALT
        } else {
            0
        });
        assert_eq!(spec.mods, expected_mods);
        assert_eq!(spec.idname, row[4].as_str().unwrap());
        assert_eq!(spec.command, row[5].as_str());
    }

    // Verify every single classification case matches the frozen pre-retirement trace.
    let cases = trace["cases"].as_array().unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let mods = (if case["ctrl"].as_bool().unwrap() {
            MOD_CTRL
        } else {
            0
        }) | (if case["shift"].as_bool().unwrap() {
            MOD_SHIFT
        } else {
            0
        }) | (if case["alt"].as_bool().unwrap() {
            MOD_ALT
        } else {
            0
        }) | (if case["oskey"].as_bool().unwrap() {
            MOD_OSKEY
        } else {
            0
        }) | (if case["any"].as_bool().unwrap() {
            MOD_ANY
        } else {
            0
        });
        let desc = item(
            case["keymap_name"].as_str().unwrap(),
            case["idname"].as_str().unwrap(),
            case["map_type"].as_str().unwrap(),
            case["key_type"].as_str().unwrap(),
            case["value"].as_str().unwrap(),
            mods,
        );
        let got = classify_item(&desc);
        let expected_reason = case["reason"].as_u64().unwrap() as u32;
        assert_eq!(
            got, expected_reason,
            "mismatch at trace index {}: {:?}",
            case["index"], desc
        );
    }
}

#[test]
fn ffi_maybe_uninit_err_short_and_ok_for_eval_and_tables() {
    assert_eq!(narwhal_ui_keymap_policy_abi(), 1);

    let batch = [
        item(
            "Object Mode",
            "transform.translate",
            "KEYBOARD",
            "G",
            "PRESS",
            0,
        ),
        item(
            "3D View",
            "narwhal.begin_typing",
            "KEYBOARD",
            "G",
            "PRESS",
            0,
        ),
        item(
            "Object Mode",
            "object.delete",
            "KEYBOARD",
            "DEL",
            "PRESS",
            0,
        ),
        item(
            "3D View",
            "view3d.copybuffer",
            "KEYBOARD",
            "C",
            "PRESS",
            MOD_CTRL,
        ),
        item(
            "3D View",
            "view3d.select_lasso",
            "MOUSE",
            "RIGHTMOUSE",
            "CLICK_DRAG",
            MOD_CTRL,
        ),
    ];
    let (descs, arena) = pack_items(&batch);

    // 1. Size-query (out_capacity = 0, null out_matches) into MaybeUninit out_count -> ERR_SHORT
    let mut out_count = MaybeUninit::<usize>::uninit();
    let status = unsafe {
        narwhal_ui_keymap_policy_eval_v1(
            descs.as_ptr(),
            descs.len(),
            arena.as_ptr(),
            arena.len(),
            std::ptr::null_mut(),
            0,
            out_count.as_mut_ptr(),
        )
    };
    assert_eq!(status, STATUS_SHORT);
    let needed = unsafe { out_count.assume_init() };
    assert_eq!(needed, 4);

    // 2. Undersized MaybeUninit output buffer -> ERR_SHORT
    let mut small_buf: [MaybeUninit<KeymapSuppressMatch>; 2] = [MaybeUninit::uninit(); 2];
    let mut out_count2 = MaybeUninit::<usize>::uninit();
    let status = unsafe {
        narwhal_ui_keymap_policy_eval_v1(
            descs.as_ptr(),
            descs.len(),
            arena.as_ptr(),
            arena.len(),
            small_buf.as_mut_ptr().cast(),
            small_buf.len(),
            out_count2.as_mut_ptr(),
        )
    };
    assert_eq!(status, STATUS_SHORT);
    assert_eq!(unsafe { out_count2.assume_init() }, 4);

    // 3. Exact-sized MaybeUninit output buffer -> OK
    let mut full_buf: [MaybeUninit<KeymapSuppressMatch>; 4] = [MaybeUninit::uninit(); 4];
    let mut out_count3 = MaybeUninit::<usize>::uninit();
    let status = unsafe {
        narwhal_ui_keymap_policy_eval_v1(
            descs.as_ptr(),
            descs.len(),
            arena.as_ptr(),
            arena.len(),
            full_buf.as_mut_ptr().cast(),
            full_buf.len(),
            out_count3.as_mut_ptr(),
        )
    };
    assert_eq!(status, STATUS_OK);
    assert_eq!(unsafe { out_count3.assume_init() }, 4);
    let results: Vec<KeymapSuppressMatch> = full_buf
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    assert_eq!(
        results,
        vec![
            KeymapSuppressMatch {
                index: 0,
                reason: REASON_COMPETING_LETTER
            },
            KeymapSuppressMatch {
                index: 2,
                reason: REASON_COMPETING_DESTRUCTIVE
            },
            KeymapSuppressMatch {
                index: 3,
                reason: REASON_COMPETING_DOCUMENT_BYPASS
            },
            KeymapSuppressMatch {
                index: 4,
                reason: REASON_COMPETING_RMB
            },
        ]
    );

    // 4. Tables export: MaybeUninit size-query -> ERR_SHORT, then exact MaybeUninit buffer -> OK
    let mut len_uninit = MaybeUninit::<usize>::uninit();
    let status = unsafe {
        narwhal_ui_keymap_policy_tables_v1(std::ptr::null_mut(), 0, len_uninit.as_mut_ptr())
    };
    assert_eq!(status, STATUS_SHORT);
    let json_len = unsafe { len_uninit.assume_init() };
    assert!(json_len > 100);

    let mut json_buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); json_len];
    let mut len_uninit2 = MaybeUninit::<usize>::uninit();
    let status = unsafe {
        narwhal_ui_keymap_policy_tables_v1(
            json_buf.as_mut_ptr().cast(),
            json_buf.len(),
            len_uninit2.as_mut_ptr(),
        )
    };
    assert_eq!(status, STATUS_OK);
    assert_eq!(unsafe { len_uninit2.assume_init() }, json_len);
    let raw: Vec<u8> = json_buf
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    assert_eq!(std::str::from_utf8(&raw).unwrap(), tables_json());
}

#[test]
fn ffi_rejects_all_overlapping_and_invalid_buffers_without_touching_memory() {
    let batch = [item(
        "Object Mode",
        "transform.translate",
        "KEYBOARD",
        "G",
        "PRESS",
        0,
    )];
    let (mut descs, mut arena) = pack_items(&batch);

    // Overlap: items vs out_matches
    let mut count = 99usize;
    let status = unsafe {
        narwhal_ui_keymap_policy_eval_v1(
            descs.as_ptr(),
            descs.len(),
            arena.as_ptr(),
            arena.len(),
            descs.as_mut_ptr().cast::<KeymapSuppressMatch>(),
            1,
            &mut count,
        )
    };
    assert_eq!(status, STATUS_INVALID);
    assert_eq!(count, 99);

    // Overlap: items vs out_count
    let mut matches = [KeymapSuppressMatch::default(); 1];
    let status = unsafe {
        narwhal_ui_keymap_policy_eval_v1(
            descs.as_ptr(),
            descs.len(),
            arena.as_ptr(),
            arena.len(),
            matches.as_mut_ptr(),
            matches.len(),
            descs.as_mut_ptr().cast::<usize>(),
        )
    };
    assert_eq!(status, STATUS_INVALID);

    // Overlap: strings vs out_matches (aligned buffer)
    let mut shared_arena = [0u64; 16];
    let shared_bytes = shared_arena.as_mut_ptr().cast::<u8>();
    unsafe {
        std::ptr::copy_nonoverlapping(arena.as_ptr(), shared_bytes, arena.len());
    }
    let mut count2 = 77usize;
    let status = unsafe {
        narwhal_ui_keymap_policy_eval_v1(
            descs.as_ptr(),
            descs.len(),
            shared_bytes,
            arena.len(),
            shared_arena.as_mut_ptr().cast::<KeymapSuppressMatch>(),
            1,
            &mut count2,
        )
    };
    assert_eq!(status, STATUS_INVALID);
    assert_eq!(count2, 77);

    // Overlap: strings vs out_count
    let status = unsafe {
        narwhal_ui_keymap_policy_eval_v1(
            descs.as_ptr(),
            descs.len(),
            shared_bytes,
            arena.len(),
            matches.as_mut_ptr(),
            matches.len(),
            shared_arena.as_mut_ptr().cast::<usize>(),
        )
    };
    assert_eq!(status, STATUS_INVALID);

    // Overlap: out_matches vs out_count
    let mut out_pair = [0usize; 4];
    let status = unsafe {
        narwhal_ui_keymap_policy_eval_v1(
            descs.as_ptr(),
            descs.len(),
            arena.as_ptr(),
            arena.len(),
            out_pair.as_mut_ptr().cast::<KeymapSuppressMatch>(),
            2,
            out_pair.as_mut_ptr(),
        )
    };
    assert_eq!(status, STATUS_INVALID);

    // Overlap in tables_v1: out_json vs out_len
    let mut tables_shared = [0usize; 8];
    let status = unsafe {
        narwhal_ui_keymap_policy_tables_v1(
            tables_shared.as_mut_ptr().cast::<u8>(),
            std::mem::size_of_val(&tables_shared),
            tables_shared.as_mut_ptr(),
        )
    };
    assert_eq!(status, STATUS_INVALID);

    // Invalid flags & invalid UTF-8 rejected cleanly.
    let mut bad_desc = descs[0];
    bad_desc.mods = 1 << 31;
    let mut count3 = 55usize;
    let status = unsafe {
        narwhal_ui_keymap_policy_eval_v1(
            &bad_desc,
            1,
            arena.as_ptr(),
            arena.len(),
            matches.as_mut_ptr(),
            matches.len(),
            &mut count3,
        )
    };
    assert_eq!(status, STATUS_INVALID);
    assert_eq!(count3, 55);

    arena[0] = 0xFF;
    let status = unsafe {
        narwhal_ui_keymap_policy_eval_v1(
            descs.as_ptr(),
            descs.len(),
            arena.as_ptr(),
            arena.len(),
            matches.as_mut_ptr(),
            matches.len(),
            &mut count3,
        )
    };
    assert_eq!(status, STATUS_INVALID);
    assert_eq!(count3, 55);
}

/// Hand-derived from the retired Python `_register_keymaps` loops (A6): the
/// expansion that used to live in `narwhal3d/ui.py` now lives in
/// `keymap_policy::registrations`. Every count, order and property is pinned.
#[test]
fn registrations_expand_exactly_like_retired_python_register_loops() {
    use crate::keymap_policy::{registrations, PropValue};
    let regs = registrations();
    // 25 shortcuts + 2 editors * 26 letters * {bare, Shift} + 2 buttons * 8 nav + 2 wheel
    assert_eq!(regs.len(), 25 + 104 + 16 + 2);

    for (r, s) in regs.iter().zip(SHORTCUTS.iter()) {
        assert_eq!(
            (
                r.keymap_name,
                r.space_type,
                r.key.as_str(),
                r.mods,
                r.idname
            ),
            (s.keymap_name, s.space_type, s.key, s.mods, s.idname)
        );
        match s.command {
            Some(c) => assert_eq!(r.props, vec![("command", PropValue::Str(c.into()))]),
            None => assert!(r.props.is_empty()),
        }
    }
    let mut i = SHORTCUTS.len();
    for (km, sp) in [("3D View", "VIEW_3D"), ("Info", "INFO")] {
        for c in 'a'..='z' {
            for mods in [0, MOD_SHIFT] {
                let r = &regs[i];
                assert_eq!(
                    (r.keymap_name, r.space_type, r.idname, r.mods),
                    (km, sp, "narwhal.begin_typing", mods)
                );
                assert_eq!(r.key, c.to_ascii_uppercase().to_string());
                assert_eq!(r.props, vec![("char", PropValue::Str(c.to_string()))]);
                i += 1;
            }
        }
    }
    for (key, idname) in [
        ("RIGHTMOUSE", "narwhal.navigate"),
        ("MIDDLEMOUSE", "narwhal.navigate_mmb"),
    ] {
        for &mods in NAV_MODIFIERS {
            let r = &regs[i];
            assert_eq!(
                (
                    r.keymap_name,
                    r.space_type,
                    r.key.as_str(),
                    r.mods,
                    r.idname
                ),
                ("3D View", "VIEW_3D", key, mods, idname)
            );
            assert!(r.props.is_empty());
            i += 1;
        }
    }
    for (key, delta) in [("WHEELINMOUSE", 1), ("WHEELOUTMOUSE", -1)] {
        let r = &regs[i];
        assert_eq!(
            (r.keymap_name, r.key.as_str(), r.mods, r.idname),
            ("3D View", key, MOD_CTRL, "view3d.zoom")
        );
        assert_eq!(
            r.props,
            vec![
                ("delta", PropValue::Int(delta)),
                ("use_cursor_init", PropValue::Bool(false))
            ]
        );
        i += 1;
    }
    assert_eq!(i, regs.len());

    // The JSON manifest the host glue iterates carries the same rows.
    let parsed: Value = serde_json::from_str(tables_json()).expect("valid tables json");
    let rows = parsed["registrations"].as_array().unwrap();
    assert_eq!(rows.len(), regs.len());
    let zoom = rows.last().unwrap();
    assert_eq!(zoom[2], "WHEELOUTMOUSE");
    assert_eq!(
        zoom[5],
        serde_json::json!([["delta", -1], ["use_cursor_init", false]])
    );
    assert_eq!(
        rows[25],
        serde_json::json!([
            "3D View",
            "VIEW_3D",
            "A",
            0,
            "narwhal.begin_typing",
            [["char", "a"]]
        ])
    );
    assert_eq!(rows[26][3], MOD_SHIFT);
}
