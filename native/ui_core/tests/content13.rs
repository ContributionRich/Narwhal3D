//! Independently captured pre-retirement Python values and menu callable outputs.
//! Exercises the same two-pass C ABI used by the host, not a second menu engine.
#[path = "support/golden27_sha256.rs"]
mod sha256;
use serde_json::{json, Value};
use std::ptr;
extern "C" {
    fn narwhal_ui_content_abi() -> u32;
    fn narwhal_ui_content_read(
        op: u32,
        input: *const u8,
        len: usize,
        output: *mut u8,
        capacity: usize,
        needed: *mut usize,
    ) -> u32;
}
const GOLDEN: &str = include_str!("data/content13_golden.json");
const PROVENANCE: &str = include_str!("data/content13_provenance.json");
const DATA: &str = include_str!("../src/content_data/content.json");
fn invoke(op: u32, args: Value) -> Value {
    // Force linkage to the crate that provides the actual exported symbols.
    assert_eq!(narwhal_ui_core::narwhal_editor_abi(), 1);
    let input = serde_json::to_vec(&args).unwrap();
    let mut needed = 0;
    unsafe {
        assert_eq!(narwhal_ui_content_abi(), 1);
        assert_eq!(
            narwhal_ui_content_read(
                op,
                input.as_ptr(),
                input.len(),
                ptr::null_mut(),
                0,
                &mut needed
            ),
            0
        );
        assert!((1..=8 * 1024 * 1024).contains(&needed));
        let mut output = vec![0u8; needed];
        let size = needed;
        assert_eq!(
            narwhal_ui_content_read(
                op,
                input.as_ptr(),
                input.len(),
                output.as_mut_ptr(),
                size,
                &mut needed
            ),
            0
        );
        assert_eq!(needed, size);
        serde_json::from_slice(&output).unwrap()
    }
}
fn fixture() -> Value {
    serde_json::from_str(GOLDEN).unwrap()
}
#[test]
fn immutable_original_provenance_and_fixture() {
    // Hard roots are deliberately NOT obtained from the mutable provenance file.
    assert_eq!(
        sha256::hash(GOLDEN.as_bytes()),
        "c4fdcab1673bfdbaf43c4e7f9fd3230c60df5485226ea37ca028bcbbd695f58d"
    );
    assert_eq!(
        sha256::hash(DATA.as_bytes()),
        "a1f9aba524c8f692e4b080610282dad42f6ab8c2ffd081b5e2a64335650242d7"
    );
    let p: Value = serde_json::from_str(PROVENANCE).unwrap();
    assert_eq!(p["base"], "438f9260");
    assert_eq!(p["unicode"], "15.1.0");
    assert_eq!(p["fixture_sha256"], sha256::hash(GOLDEN.as_bytes()));
    assert_eq!(p["content_sha256"], sha256::hash(DATA.as_bytes()));
    let roots = [
        (
            "toolbar_data",
            "b2cc1bf849f2d8515701562a51c3df14f81811dc12ea710639671a6abaa7543e",
        ),
        (
            "toolbar_macro_data",
            "3ec388551e7223d26e2719be3524981cc0f75d7ccd9d76934c006b839edd3c92",
        ),
        (
            "menubar_resource_data",
            "cb6cba22408dfddd2dc78a2fb4fd9ba202d72f2c2180f8ca3ad869299594a29e",
        ),
        (
            "flyout_icon_data",
            "1ce1eb6a16296e638890eb0ebf333b218f0e340cd1c9580a67abda194e272986",
        ),
    ];
    assert_eq!(p["sources"].as_object().unwrap().len(), 4);
    for (name, hash) in roots {
        assert_eq!(p["sources"][format!("narwhal3d/{name}.py")], hash);
    }
}
#[test]
fn every_authored_typed_value_matches_original() {
    let f = fixture();
    let exports = f["exports"].as_object().unwrap();
    assert_eq!(exports.len(), 4);
    for (name, expected) in exports {
        assert_eq!(
            invoke(0, json!({"name":name})),
            *expected,
            "{name}: full typed content/order"
        );
    }
}
#[test]
fn five_registry_snapshots_and_synthetic_unicode_match_original() {
    let f = fixture();
    let cases = f["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 6);
    assert_eq!(
        cases
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "full_current",
            "empty",
            "subset",
            "missing_future",
            "newly_registered",
            "synthetic_unicode"
        ]
    );
    for case in cases {
        let mut args = json!({"registered":case["registry"]});
        if let Some(tabs) = case.get("tabs") {
            args["tabs"] = tabs.clone();
        }
        assert_eq!(
            invoke(1, args.clone()),
            case["groups"],
            "{} groups",
            case["name"]
        );
        let menus = invoke(2, args);
        assert_eq!(menus, case["menus"], "{} expanded menus", case["name"]);
        if let Some(counts) = case.get("counts") {
            assert_eq!(
                invoke(3, json!({"menus":menus})),
                *counts,
                "{} counts",
                case["name"]
            );
        }
    }
}
#[test]
fn ffi_descriptors_schema_capacity_and_no_partial_output() {
    let input = br#"{"name":"toolbar_data"}"#;
    let mut needed = 999;
    unsafe {
        assert_eq!(
            narwhal_ui_content_read(0, ptr::null(), input.len(), ptr::null_mut(), 0, &mut needed),
            1
        );
        assert_eq!(
            narwhal_ui_content_read(
                0,
                input.as_ptr(),
                input.len(),
                ptr::null_mut(),
                1,
                &mut needed
            ),
            1
        );
        assert_eq!(
            narwhal_ui_content_read(
                0,
                input.as_ptr(),
                8 * 1024 * 1024 + 1,
                ptr::null_mut(),
                0,
                &mut needed
            ),
            3
        );
        assert_eq!(needed, 0);
        assert_eq!(
            narwhal_ui_content_read(
                0,
                input.as_ptr(),
                input.len(),
                ptr::null_mut(),
                0,
                ptr::null_mut()
            ),
            1
        );
        assert_eq!(
            narwhal_ui_content_read(
                99,
                input.as_ptr(),
                input.len(),
                ptr::null_mut(),
                0,
                &mut needed
            ),
            1
        );
        assert_eq!(needed, 0);
        assert_eq!(
            narwhal_ui_content_read(0, b"{".as_ptr(), 1, ptr::null_mut(), 0, &mut needed),
            2
        );
        let mut out = [0xa5; 8];
        assert_eq!(
            narwhal_ui_content_read(
                0,
                input.as_ptr(),
                input.len(),
                out.as_mut_ptr(),
                out.len(),
                &mut needed
            ),
            3
        );
        assert!(needed > out.len());
        assert_eq!(out, [0xa5; 8]);
        let bad=serde_json::to_vec(&json!({"registered":[],"tabs":{"t":"tuple","v":[{"t":"dict","v":[["name","Curve Tools"],["buttons",{"t":"tuple","v":[{"t":"dict","v":[]}]}]]}]}})).unwrap();
        assert_eq!(
            narwhal_ui_content_read(1, bad.as_ptr(), bad.len(), ptr::null_mut(), 0, &mut needed),
            0
        );
        let unknown = br#"{"name":"no such content"}"#;
        assert_eq!(
            narwhal_ui_content_read(
                0,
                unknown.as_ptr(),
                unknown.len(),
                ptr::null_mut(),
                0,
                &mut needed
            ),
            2
        );
    }
}

#[test]
fn command_walker_preserves_nested_order_duplicates_and_empty_exclusion() {
    let row = |command: Value| json!({"t":"tuple","v":["item","label","",command]});
    let nested = json!({"t":"tuple","v":[row(json!("line")),row(json!("new"))]});
    let rows = json!({"t":"tuple","v":[row(json!("new")),row(Value::Null),row(json!("")),
        {"t":"tuple","v":["popup","child","",nested,null]},row(json!("circle")),
        {"t":"tuple","v":["sep","","",null]}]});
    assert_eq!(
        invoke(4, json!({"rows":rows})),
        json!({"t":"tuple","v":["new","line","new","circle"]})
    );
}

fn file_menu_label(registered: &[&str], command: &str) -> Option<String> {
    let menus = invoke(2, json!({ "registered": registered }));
    let file = menus["v"]
        .as_array()?
        .iter()
        .find(|m| m["v"][0] == "File")?
        .clone();
    file["v"][1]["v"].as_array()?.iter().find_map(|row| {
        let items = row["v"].as_array()?;
        (items.len() == 4 && items[0] == "item" && items[3] == command)
            .then(|| items[1].as_str().unwrap().to_owned())
    })
}

#[test]
fn registered_incremental_save_drops_the_unavailable_suffix_only_when_registered() {
    // #535: IncrementalSave is a real command; its frozen File row must not keep saying
    // "(Not implemented)" once registered, and must keep saying so when it is not.
    assert_eq!(
        file_menu_label(&["save", "incrementalsave"], "incrementalsave").as_deref(),
        Some("Incremental Save")
    );
    assert_eq!(
        file_menu_label(&["save"], "incrementalsave").as_deref(),
        Some("Incremental Save (Not implemented)")
    );
    // Other unbuilt File rows are untouched.
    assert_eq!(
        file_menu_label(&["save", "incrementalsave"], "savesmall").as_deref(),
        Some("Save Small (Not implemented)")
    );
}

#[test]
fn quick_curve_blend_right_click_runs_the_registered_blendcrv() {
    // The "Adjustable curve blend" button's right-click ("Quick curve blend") named an
    // unregistered `blend` command, so it was always refused. BlendCrv builds the blend
    // directly (no interactive adjustment), which is the quick blend.
    fn walk(v: &Value, found: &mut Vec<(String, String)>) {
        match v {
            Value::Array(items) => items.iter().for_each(|i| walk(i, found)),
            Value::Object(map) => {
                if map.get("t").and_then(Value::as_str) == Some("dict") {
                    let pairs = map["v"].as_array().unwrap();
                    let get = |k: &str| {
                        pairs.iter().find_map(|p| {
                            (p[0] == k).then(|| p[1].as_str().unwrap_or("").to_owned())
                        })
                    };
                    if get("text").as_deref() == Some("Adjustable curve blend") {
                        found.push((get("command").unwrap(), get("right_command").unwrap()));
                    }
                }
                map.values().for_each(|i| walk(i, found));
            }
            _ => {}
        }
    }
    let data: Value = serde_json::from_str(DATA).unwrap();
    let mut found = Vec::new();
    walk(&data["resources"]["toolbar_data"], &mut found);
    assert_eq!(found.len(), 2, "Curve tab and Curve Tools flyout");
    for (left, right) in found {
        assert_eq!((left.as_str(), right.as_str()), ("blendcrv", "blendcrv"));
    }
    assert!(DATA.contains(r#""! _BlendCrv","! _BlendCrv""#));
    assert!(!DATA.contains(r#""! _Blend""#));
}

fn tools_layers_rows(registered: &[&str]) -> Vec<(String, String)> {
    let menus = invoke(2, json!({ "registered": registered }));
    let tools = menus["v"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["v"][0] == "Tools")
        .unwrap()
        .clone();
    let popup = tools["v"][1]["v"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["v"][0] == "popup" && row["v"][1] == "Layers")
        .unwrap()
        .clone();
    popup["v"][3]["v"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let c = c["v"].as_array().unwrap();
            (c[1].as_str().unwrap().into(), c[3].as_str().unwrap().into())
        })
        .collect()
}

#[test]
fn registered_layer_commands_join_tools_layers_only_when_registered() {
    let base = ["layer", "layerstatemanager"];
    let keys = |rows: Vec<(String, String)>| rows.into_iter().map(|r| r.1).collect::<Vec<_>>();
    assert_eq!(
        keys(tools_layers_rows(&base)),
        ["layer", "layerstatemanager"]
    );
    let added = [
        ("changetocurrentlayer", "Change Objects to Current Layer"),
        ("setlayertoobject", "Set Current Layer to Object"),
        ("onelayeroff", "Turn Off Layer of Object"),
        ("matchlayer", "Match Object Layer"),
        ("sellayernumber", "Select Objects by Layer Number"),
        ("onelayeron", "Show Only One Layer"),
        ("copytolayer", "Copy Objects to Layer"),
        ("duplayer", "Duplicate Layer"),
    ];
    let mut all = base.to_vec();
    all.extend(added.iter().map(|(key, _)| *key));
    let rows = tools_layers_rows(&all);
    let want: Vec<(String, String)> = added
        .iter()
        .map(|(key, label)| (label.to_string(), key.to_string()))
        .collect();
    assert_eq!(rows[2..], want[..]);
    // each row appears only once its command is registered
    let without_first = tools_layers_rows(&all[..all.len() - 1]);
    assert_eq!(without_first.len(), rows.len() - 1);
}

/// The Transform menu's "Mirror and Array" leaves as (label, command).
fn mirror_and_array(registered: &[&str]) -> Vec<(String, String)> {
    let menus = invoke(2, json!({ "registered": registered }));
    let transform = menus["v"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["v"][0] == "Transform")
        .unwrap()
        .clone();
    let popup = transform["v"][1]["v"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["v"][0] == "popup" && row["v"][1] == "Mirror and Array")
        .unwrap()
        .clone();
    popup["v"][3]["v"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let c = c["v"].as_array().unwrap();
            (c[1].as_str().unwrap().into(), c[3].as_str().unwrap().into())
        })
        .collect()
}

#[test]
fn registered_array_linear_takes_the_linear_array_row() {
    let pair = |l: &str, c: &str| (l.to_owned(), c.to_owned());
    assert_eq!(
        mirror_and_array(&["mirror", "array", "arraypolar", "arraylinear"]),
        [
            pair("Mirror", "mirror"),
            pair("Rectangular Array", "array"),
            pair("Linear Array", "arraylinear"),
            pair("Polar Array", "arraypolar"),
        ]
    );
    // Until ArrayLinear is built the frozen rows are untouched.
    assert_eq!(
        mirror_and_array(&["mirror", "array", "arraypolar"]),
        [
            pair("Mirror", "mirror"),
            pair("Linear Array", "array"),
            pair("Polar Array", "arraypolar"),
        ]
    );
}
