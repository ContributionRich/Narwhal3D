//! Windows native-identity and ZIP-helper contracts (ported from
//! spike/test_windows_release.py and the Windows halves of the release suites).
//! `tests/windows_release_mutations.rs` recompiles real faults against these.
use super::*;
use crate::windows_assemble::{application_core_inputs, civil, write_zip};
use std::path::PathBuf;

fn scratch() -> Scratch {
    Scratch::new(&std::env::temp_dir(), "nw-windows-release-test-").unwrap()
}
fn put(path: &Path, data: &[u8]) -> PathBuf {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
    path.to_path_buf()
}
/// Synthetic mapped PE32+ DLL: real export RVAs, ordinals, constant-return
/// leaves (`mov eax, value; ret`) and one import directory entry per DLL.
pub(crate) fn pe(exports: &[(&str, u32)], imports: &[(&str, &[&str])]) -> Vec<u8> {
    let align = |v: u32| (v + 0xff) & !0xff;
    let n = exports.len() as u32;
    let names_rva = 0x1040;
    let functions_rva = names_rva + 4 * n;
    let ordinals_rva = functions_rva + 4 * n;
    let strings_rva = align(ordinals_rva + 2 * n);
    let export_end = strings_rva + 0x80 * n;
    let code_rva = align(export_end + 0x100);
    let import_rva = align(code_rva + 0x10 * n + 0x100);
    let thunks_rva = import_rva + 0x20 * (imports.len() as u32 + 1);
    let slots: u32 = imports.iter().map(|(_, s)| s.len() as u32 + 1).sum();
    let import_names_rva = align(thunks_rva + 8 * slots);
    let end = import_names_rva + 0x40 * slots;
    let section = align(end - 0x1000) + 0x200;
    let mut data = vec![0u8; 0x200 + section as usize];
    let at = |rva: u32| (rva - 0x1000 + 0x200) as usize;
    let w16 = |d: &mut Vec<u8>, o: usize, v: u16| d[o..o + 2].copy_from_slice(&v.to_le_bytes());
    let w32 = |d: &mut Vec<u8>, o: usize, v: u32| d[o..o + 4].copy_from_slice(&v.to_le_bytes());
    let w64 = |d: &mut Vec<u8>, o: usize, v: u64| d[o..o + 8].copy_from_slice(&v.to_le_bytes());
    data[..2].copy_from_slice(b"MZ");
    w32(&mut data, 0x3c, 0x80);
    data[0x80..0x84].copy_from_slice(b"PE\0\0");
    w16(&mut data, 0x84, 0x8664);
    w16(&mut data, 0x86, 1);
    w16(&mut data, 0x94, 240);
    w16(&mut data, 0x96, 0x2002);
    w16(&mut data, 0x98, 0x20b);
    w32(&mut data, 0x98 + 60, 0x200);
    w32(&mut data, 0x98 + 112, 0x1000);
    w32(&mut data, 0x98 + 116, export_end - 0x1000);
    w32(&mut data, 0x98 + 120, import_rva);
    w32(&mut data, 0x98 + 124, 0x20 * (imports.len() as u32 + 1));
    w32(&mut data, 0x188 + 8, section);
    w32(&mut data, 0x188 + 12, 0x1000);
    w32(&mut data, 0x188 + 16, section);
    w32(&mut data, 0x188 + 20, 0x200);
    let e = at(0x1000);
    for (offset, v) in [
        (20, n),
        (24, n),
        (28, functions_rva),
        (32, names_rva),
        (36, ordinals_rva),
    ] {
        w32(&mut data, e + offset, v);
    }
    for (i, (name, value)) in exports.iter().enumerate() {
        let i = i as u32;
        let name_rva = strings_rva + 0x80 * i;
        let function_rva = code_rva + 0x10 * i;
        w32(&mut data, at(names_rva + 4 * i), name_rva);
        w32(&mut data, at(functions_rva + 4 * i), function_rva);
        w16(&mut data, at(ordinals_rva + 2 * i), i as u16);
        assert!(name.len() < 0x7f);
        data[at(name_rva)..at(name_rva) + name.len()].copy_from_slice(name.as_bytes());
        let f = at(function_rva);
        data[f] = 0xb8;
        w32(&mut data, f + 1, *value);
        data[f + 5] = 0xc3;
    }
    let mut thunk = thunks_rva;
    let mut name_slot = import_names_rva;
    for (k, (dll, symbols)) in imports.iter().enumerate() {
        let d = at(import_rva + 20 * k as u32);
        w32(&mut data, d, thunk);
        w32(&mut data, d + 12, name_slot);
        w32(&mut data, d + 16, thunk);
        data[at(name_slot)..at(name_slot) + dll.len()].copy_from_slice(dll.as_bytes());
        name_slot += 0x40;
        for symbol in *symbols {
            w64(&mut data, at(thunk), name_slot as u64);
            data[at(name_slot) + 2..at(name_slot) + 2 + symbol.len()]
                .copy_from_slice(symbol.as_bytes());
            name_slot += 0x40;
            thunk += 8;
        }
        thunk += 8;
    }
    data
}
const KERNEL: &[(&str, &[&str])] = &[("KERNEL32.dll", &["Sleep"])];

/// Replace every `mov eax, value; ret` leaf with NOPs (unknown code generation).
fn nop_leaves(mut data: Vec<u8>, value: u32) -> Vec<u8> {
    let mut leaf = vec![0xb8];
    leaf.extend(value.to_le_bytes());
    leaf.push(0xc3);
    let mut i = 0;
    while i + 6 <= data.len() {
        if data[i..i + 6] == leaf[..] {
            data[i..i + 6].fill(0x90);
        }
        i += 1;
    }
    data
}

// ---------------- application core ----------------

fn app_pe(overrides: &[(&str, u32)], missing: &[&str]) -> Vec<u8> {
    let names: Vec<String> = application_core_expected_exports()
        .into_iter()
        .filter(|n| !missing.contains(&n.as_str()))
        .collect();
    let refs: Vec<(&str, u32)> = names
        .iter()
        .map(|n| {
            let v = overrides
                .iter()
                .find(|(k, _)| k == n)
                .map(|(_, v)| *v)
                .or((n == "narwhal_save_jobs_abi").then_some(2))
                .unwrap_or(1);
            (n.as_str(), v)
        })
        .collect();
    pe(&refs, KERNEL)
}

#[test]
fn application_core_pe_wrong_abi_and_missing_export() {
    let dir = scratch();
    let dll = dir.0.join("narwhal_application_core.dll");
    assert_eq!(application_core_expected_exports().len(), 51);
    assert_eq!(APPLICATION_CORE_EXPORTS.len(), 47);
    for symbol in [
        "nc_session_extrude_state",
        "nc_session_loft_state",
        "nc_session_set_curvature_target",
    ] {
        assert!(application_core_expected_exports().contains(&symbol.to_string()));
    }
    put(&dll, &app_pe(&[], &[]));
    assert_eq!(
        verify_application_core_identity(&dll).unwrap().exports,
        application_core_expected_exports()
    );
    let mut bad = vec![
        app_pe(&[("narwhal_session_abi", 2)], &[]),
        app_pe(&[("narwhal_history_abi", 2)], &[]),
        app_pe(&[("narwhal_object_registry_abi", 2)], &[]),
        app_pe(&[("narwhal_object_observation_abi", 2)], &[]),
        app_pe(&[("narwhal_clipboard_envelope_abi", 2)], &[]),
        app_pe(&[("narwhal_save_jobs_abi", 1)], &[]),
        app_pe(&[], &["narwhal_history_abi", "narwhal_history_json"]),
        app_pe(&[], &APPLICATION_CORE_REGISTRY_EXPORTS),
        nop_leaves(app_pe(&[], &[]), 1),
    ];
    for symbol in application_core_expected_exports() {
        bad.push(app_pe(&[], &[symbol.as_str()]));
    }
    for (i, data) in bad.iter().enumerate() {
        put(&dll, data);
        assert!(
            verify_application_core_identity(&dll).is_err(),
            "application-core fixture {i} was admitted"
        );
    }
    put(&dll, &app_pe(&[], &[]));
    verify_application_core_identity(&dll).unwrap();
}

/// A small source tree with the application-core inventory roots.
fn app_source(root: &Path) -> PathBuf {
    let source = root.join("source");
    put(
        &source.join("native/application_core/Cargo.toml"),
        b"source fixture",
    );
    for name in ["command_core", "document_mirror", "pure_core", "startup"] {
        put(
            &source.join("native").join(name).join("Cargo.toml"),
            name.as_bytes(),
        );
    }
    source
}

#[test]
fn application_core_build_driver_binds_staged_bytes() {
    let dir = scratch();
    let source = app_source(&dir.0);
    let snapshot = dir.0.join("before.json");
    let dll = put(
        &dir.0.join("narwhal_application_core.dll"),
        &app_pe(&[], &[]),
    );
    application_core_inputs(&source, "before", &snapshot, None).unwrap();
    application_core_inputs(&source, "after", &snapshot, Some(&dll)).unwrap();
    let receipt: Value =
        serde_json::from_slice(&fs::read(dir.0.join("application-core-source.json")).unwrap())
            .unwrap();
    assert_eq!(
        receipt,
        json!({"inputs": source_inventory(&source, "application_core").unwrap(),
               "sha256": sha256_file(&dll).unwrap(), "abi": 1, "history_abi": 1})
    );
    put(
        &source.join("native/application_core/Cargo.toml"),
        b"changed source fixture",
    );
    assert!(application_core_inputs(&source, "after", &snapshot, Some(&dll)).is_err());
    application_core_inputs(&source, "before", &snapshot, None).unwrap();
    for data in [
        app_pe(&[("narwhal_session_abi", 2)], &[]),
        app_pe(&[("narwhal_history_abi", 2)], &[]),
        app_pe(&[], &["narwhal_history_abi", "narwhal_history_json"]),
        app_pe(&[], &["narwhal_history_json"]),
    ] {
        put(&dll, &data);
        assert!(application_core_inputs(&source, "after", &snapshot, Some(&dll)).is_err());
    }
    assert!(application_core_inputs(&source, "sideways", &snapshot, None).is_err());
}

// ---------------- ui core ----------------

fn ui_pe(overrides: &[(&str, u32)], missing: &[&str], unknown: bool) -> Vec<u8> {
    let constants: BTreeMap<String, u32> = ui_core_constant_exports().into_iter().collect();
    let names: Vec<String> = ui_core_exports()
        .into_iter()
        .filter(|n| !missing.contains(&n.as_str()))
        .collect();
    let values: Vec<(&str, u32)> = names
        .iter()
        .map(|n| {
            let v = overrides
                .iter()
                .find(|(k, _)| k == n)
                .map(|(_, v)| *v)
                .or_else(|| constants.get(n).copied())
                .unwrap_or(1);
            (
                n.as_str(),
                if unknown && n == "narwhal_popup_abi" {
                    0x9090_9090
                } else {
                    v
                },
            )
        })
        .collect();
    pe(&values, KERNEL)
}

#[test]
fn ui_core_static_abi_old_editor_missing_exports_and_unknown_codegen() {
    let dir = scratch();
    let path = dir.0.join("narwhal_ui_core.dll");
    put(&path, &ui_pe(&[], &[], false));
    assert_eq!(
        verify_ui_core_identity(&path).unwrap().exports,
        ui_core_exports()
    );
    let constants = ui_core_constant_exports();
    assert!(constants.len() >= 34, "every ui ABI leaf stays pinned");
    for symbol in [
        "narwhal_transcript_abi",
        "narwhal_transcript_capabilities",
        "narwhal_ui_content_abi",
        "narwhal_popup_abi",
    ] {
        assert!(
            constants.iter().any(|(n, _)| n == symbol),
            "{symbol} unpinned"
        );
    }
    let mut cases: Vec<Vec<u8>> = constants
        .iter()
        .map(|(name, value)| ui_pe(&[(name.as_str(), value + 1)], &[], false))
        .collect();
    cases.push(ui_pe(&[], &[], true));
    let popup: Vec<String> = ui_core_exports()
        .into_iter()
        .filter(|n| n.starts_with("narwhal_popup"))
        .collect();
    cases.push(ui_pe(
        &[],
        &popup.iter().map(String::as_str).collect::<Vec<_>>(),
        false,
    ));
    for name in ui_core_exports() {
        cases.push(ui_pe(&[], &[name.as_str()], false));
    }
    for (i, data) in cases.iter().enumerate() {
        put(&path, data);
        assert!(
            verify_ui_core_identity(&path).is_err(),
            "ui fixture {i} admitted"
        );
    }
}

/// A ui_core source tree holding every required source name.
fn ui_source(root: &Path) -> PathBuf {
    let source = root.join("source");
    for name in strings(&ui_core_contract()["required_source"]) {
        put(&source.join("native/ui_core").join(&name), name.as_bytes());
    }
    source
}
fn ui_receipt(directory: &Path, source: &Path) {
    let receipt = json!({"inputs": source_inventory(source, "ui_core").unwrap(),
                         "sha256": sha256_file(&directory.join("narwhal_ui_core.dll")).unwrap()});
    put(
        &directory.join(ui_core_source_receipt()),
        receipt.to_string().as_bytes(),
    );
}

#[test]
fn ui_core_source_receipt_requires_every_source() {
    let dir = scratch();
    let source = ui_source(&dir.0);
    let lib = put(&dir.0.join("bin/narwhal_ui_core.dll"), b"MZ ui");
    ui_receipt(lib.parent().unwrap(), &source);
    verify_ui_core_source(lib.parent().unwrap(), &source, "narwhal_ui_core.dll").unwrap();
    fs::remove_file(source.join("native/ui_core/TRANSCRIPT.md")).unwrap();
    ui_receipt(lib.parent().unwrap(), &source);
    assert!(verify_ui_core_source(lib.parent().unwrap(), &source, "narwhal_ui_core.dll").is_err());
}

// ---------------- pure core ----------------

fn pure_names() -> Vec<String> {
    let mut names = vec!["narwhal_pure_core_abi_version".to_owned()];
    for name in pure_core_parse_exports()
        .into_iter()
        .chain(pure_core_retirement_exports())
        .chain(PURE_CORE_ADDITIVE_EXPORTS.iter().map(|s| s.to_string()))
    {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}
fn pure_pe(overrides: &[(&str, u32)], missing: &str) -> Vec<u8> {
    let names = pure_names();
    let values: Vec<(&str, u32)> = names
        .iter()
        .filter(|n| *n != missing)
        .map(|n| {
            let constant = PURE_CORE_CONSTANT_EXPORTS
                .iter()
                .find(|(k, _)| k == n)
                .map_or(1, |(_, v)| *v);
            let v = overrides
                .iter()
                .find(|(k, _)| k == n)
                .map_or(constant, |(_, v)| *v);
            (n.as_str(), v)
        })
        .collect();
    pe(&values, &[("kernel32.dll", &["Sleep"])])
}
fn identity_of(mut exports: Vec<String>) -> PeIdentity {
    exports.sort();
    PeIdentity {
        machine: "pe32plus-x86-64".into(),
        exports,
        dependencies: vec![],
        import_symbols: BTreeMap::new(),
    }
}

#[test]
fn pure_core_static_identity_and_native_execution_hook() {
    let dir = scratch();
    let path = put(&dir.0.join("core.dll"), &pure_pe(&[], ""));
    let called = std::cell::RefCell::new(Vec::new());
    let probe = |name: &str, _: &Path| -> R<()> {
        called.borrow_mut().push(name.to_owned());
        Ok(())
    };
    let record = pure_core_record_with(&path, false, &probe).unwrap();
    assert_eq!(record["parse_abi"], json!(2));
    assert!(called.borrow().is_empty(), "no cross-host semantic claim");
    pure_core_record_with(&path, true, &probe).unwrap();
    assert_eq!(
        *called.borrow(),
        ["PURE_CORE_PARSE_PROBE", "PURE_CORE_RETIREMENT_PROBE"]
    );
    for refused in ["PURE_CORE_PARSE_PROBE", "PURE_CORE_RETIREMENT_PROBE"] {
        let failing = |name: &str, _: &Path| -> R<()> {
            if name == refused {
                Err(format!("{name} semantic mutant"))
            } else {
                Ok(())
            }
        };
        let error = pure_core_record_with(&path, true, &failing).unwrap_err();
        assert!(error.contains("semantic mutant"), "{error}");
    }
    assert_eq!(
        PURE_CORE_CONSTANT_EXPORTS
            .iter()
            .map(|(_, v)| *v)
            .collect::<Vec<_>>(),
        [1, 2, 2, 2, 1, 14, 1, 2, 1, 1]
    );
}

#[test]
fn pure_core_exports_parser_retirement_and_additive_owners_required() {
    let all = pure_names();
    check_pure_core_exports(&identity_of(all.clone())).unwrap();
    for (group, message) in [
        (pure_core_parse_exports(), "parser ABI exports"),
        (pure_core_retirement_exports(), "retirement"),
        (
            PURE_CORE_ADDITIVE_EXPORTS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            "additive",
        ),
    ] {
        assert!(!group.is_empty());
        for missing in group {
            let error = check_pure_core_exports(&identity_of(
                all.iter().filter(|n| **n != missing).cloned().collect(),
            ))
            .unwrap_err();
            assert!(
                error.contains(message) || error.contains("parser") || error.contains("retirement"),
                "{missing}: {error}"
            );
        }
    }
    let mut duplicated = all.clone();
    duplicated.push(PURE_CORE_ADDITIVE_EXPORTS[0].into());
    assert!(check_pure_core_exports(&identity_of(duplicated)).is_err());
}

#[test]
fn pure_core_pe_missing_exports_and_wrong_parser_abi() {
    let dir = scratch();
    let path = dir.0.join("core.dll");
    let none = |_: &str, _: &Path| -> R<()> { Ok(()) };
    put(&path, &pure_pe(&[], ""));
    assert_eq!(
        pure_core_record_with(&path, false, &none).unwrap()["parse_abi"],
        json!(2)
    );
    let mut cases = vec![
        pure_pe(&[("narwhal_pure_core_parse_abi", 1)], ""),
        pure_pe(&[("narwhal_pure_core_svgpath_owned_version", 1)], ""),
        pure_pe(&[("narwhal_pure_core_alias_identity", 14)], ""),
        pure_pe(&[("narwhal_pure_core_dxf_owned_abi_version", 1)], ""),
        pure_pe(&[("narwhal_pure_core_dxf_reader24_abi_version", 2)], ""),
    ];
    for name in pure_names() {
        cases.push(pure_pe(&[], &name));
    }
    for (i, data) in cases.iter().enumerate() {
        put(&path, data);
        assert!(
            pure_core_record_with(&path, false, &none).is_err(),
            "pure fixture {i} admitted"
        );
    }
    put(&path, &pure_pe(&[], ""));
    pure_core_record_with(&path, false, &none).unwrap();
}

// ---------------- geometry / platform / automation ----------------

fn geometry_identity(exports: Vec<String>, dependencies: &[&str]) -> PeIdentity {
    PeIdentity {
        machine: "pe32plus-x86-64".into(),
        exports,
        dependencies: dependencies.iter().map(|s| s.to_string()).collect(),
        import_symbols: BTreeMap::new(),
    }
}
const GOOD_OCCT: [&str; 11] = [
    "kernel32.dll",
    "tkbo-a95b458a.dll",
    "tkbrep-20caede0.dll",
    "tkernel-17e892f6.dll",
    "tkg3d-bffb89c7.dll",
    "tkgeomalgo-b6e9f0c2.dll",
    "tkgeombase-8b58f227.dll",
    "tkmath-0d10d50e.dll",
    "tkprim-589f0279.dll",
    "tkshhealing-a2154896.dll",
    "tktopalgo-460f2aa9.dll",
];

#[test]
fn geometry_core_exact_abi_bounded_msvc_thunks_and_hashed_occt_imports() {
    let mut required: Vec<String> = geometry_artifact_receipt::EXPORTS
        .iter()
        .map(|s| s.to_string())
        .collect();
    required.sort();
    assert_eq!(required.len(), 75);
    for name in [
        "narwhal_geometry_core_prepare_freeform_v1",
        "narwhal_geometry_core_recipe_replay_v1",
        "narwhal_geometry_core_cap_exact_v1",
        "narwhal_geometry_core_join_exact_v1",
        "narwhal_geometry_core_verify_join_v1",
        "narwhal_geometry_core_sweep1_parallel_v1",
    ] {
        assert!(required.iter().any(|e| e == name), "{name}");
    }
    let mut with_thunk = required.clone();
    with_thunk.push("??_FBRepBuilderAPI_Sewing@@QEAAXXZ".into());
    check_geometry_core(&geometry_identity(with_thunk, &GOOD_OCCT)).unwrap();
    let fixture_deps: Vec<String> = GEOMETRY_REQUIRED_OCCT_IMPORT_PREFIXES
        .iter()
        .map(|p| format!("{p}fixture.dll"))
        .collect();
    let fixture_deps: Vec<&str> = fixture_deps.iter().map(String::as_str).collect();
    check_geometry_core(&geometry_identity(required.clone(), &fixture_deps)).unwrap();
    let mut bad: Vec<Vec<String>> = (0..required.len())
        .map(|i| {
            let mut v = required.clone();
            v.remove(i);
            v
        })
        .collect();
    for extra in [
        required[0].as_str(),
        "narwhal_geometry_core_unexpected_v1",
        "unexpected_export",
    ] {
        let mut v = required.clone();
        v.push(extra.into());
        bad.push(v);
    }
    for exports in bad {
        assert!(check_geometry_core(&geometry_identity(exports, &GOOD_OCCT)).is_err());
    }
    assert!(check_geometry_core(&geometry_identity(required.clone(), &["TKBin.dll"])).is_err());
    let mut unpinned = GOOD_OCCT.to_vec();
    unpinned.push("tkbin.dll");
    let error = check_geometry_core(&geometry_identity(required.clone(), &unpinned)).unwrap_err();
    assert!(error.contains("unpinned"), "{error}");
    let mut incomplete = GOOD_OCCT.to_vec();
    incomplete.retain(|d| !d.starts_with("tkprim-"));
    assert!(check_geometry_core(&geometry_identity(required, &incomplete)).is_err());
}

#[test]
fn geometry_core_reads_actual_pe_imports() {
    let dir = scratch();
    let exports: Vec<(&str, u32)> = geometry_artifact_receipt::EXPORTS
        .iter()
        .map(|e| (*e, 1))
        .collect();
    let imports: Vec<(&str, &[&str])> = GOOD_OCCT.iter().map(|d| (*d, &["Sym"][..])).collect();
    let path = put(
        &dir.0.join("narwhal_geometry_core.dll"),
        &pe(&exports, &imports),
    );
    let identity = verify_geometry_core_identity(&path).unwrap();
    assert_eq!(identity.dependencies, GOOD_OCCT.to_vec());
}

#[test]
fn platform_core_dialog_imports_and_no_launch_api() {
    let exports: Vec<String> = PLATFORM_CORE_EXPORTS
        .iter()
        .map(|s| s.to_string())
        .collect();
    let good = |symbols: &[(&str, &[&str])]| PeIdentity {
        machine: "pe32plus-x86-64".into(),
        exports: exports.clone(),
        dependencies: symbols.iter().map(|(d, _)| d.to_string()).collect(),
        import_symbols: symbols
            .iter()
            .map(|(d, s)| (d.to_string(), s.iter().map(|x| x.to_string()).collect()))
            .collect(),
    };
    check_platform_core(&good(&[
        ("comdlg32.dll", &["GetOpenFileNameW"]),
        ("user32.dll", &["MessageBoxW"]),
    ]))
    .unwrap();
    assert!(check_platform_core(&good(&[("user32.dll", &["MessageBoxW"])])).is_err());
    assert!(check_platform_core(&good(&[
        ("comdlg32.dll", &[]),
        ("user32.dll", &[]),
        ("shell32.dll", &[])
    ]))
    .is_err());
    assert!(check_platform_core(&good(&[
        ("comdlg32.dll", &[]),
        ("user32.dll", &[]),
        ("kernel32.dll", &["CreateProcessW"])
    ]))
    .is_err());
    let mut extra = good(&[("comdlg32.dll", &[]), ("user32.dll", &[])]);
    extra.exports.push("narwhal_platform_extra".into());
    assert!(check_platform_core(&extra).is_err());
}

#[test]
fn automation_exports_are_required() {
    let required: Vec<String> = AUTOMATION_EXPORTS.iter().map(|s| s.to_string()).collect();
    check_automation_core(&identity_of(required.clone())).unwrap();
    let mut bad: Vec<Vec<String>> = (0..3)
        .map(|i| {
            let mut v = required.clone();
            v.remove(i);
            v
        })
        .collect();
    bad.push(vec![]);
    let mut extra = required.clone();
    extra.push("unexpected_workflow_export".into());
    bad.push(extra);
    for exports in bad {
        assert!(check_automation_core(&identity_of(exports)).is_err());
    }
}

#[test]
fn pe_reader_refuses_malformed_images() {
    let good = pe(&[("narwhal_workflow_abi", 1)], KERNEL);
    inspect_pe(&good, "x.dll", &[("narwhal_workflow_abi", 1)]).unwrap();
    assert!(inspect_pe(&good, "x.dll", &[("narwhal_workflow_abi", 2)]).is_err());
    assert!(inspect_pe(&good[..0x30], "x.dll", &[]).is_err());
    let mut not_dll = good.clone();
    not_dll[0x96] = 0x02;
    not_dll[0x97] = 0x00;
    assert!(inspect_pe(&not_dll, "x.dll", &[])
        .unwrap_err()
        .contains("executable DLL"));
    let mut wrong_machine = good.clone();
    wrong_machine[0x84] = 0x4c;
    wrong_machine[0x85] = 0x01;
    assert!(inspect_pe(&wrong_machine, "x.dll", &[]).is_err());
    assert!(inspect_pe(&pe(&[("a", 1)], &[]), "x.dll", &[])
        .unwrap_err()
        .contains("import"));
    let identity = inspect_pe(&good, "x.dll", &[]).unwrap();
    assert_eq!(identity.dependencies, ["kernel32.dll"]);
    assert_eq!(identity.import_symbols["kernel32.dll"], ["Sleep"]);
}

// ---------------- package paths ----------------

// ---------------- exact-save helper record ----------------

// ---------------- assembler ----------------

#[test]
fn zip_confinement_crc_and_deterministic_writer() {
    use std::io::Write;
    let dir = scratch();
    let package = dir.0.join("Package");
    put(&package.join("file.txt"), b"ok");
    put(&package.join("a/b.txt"), b"nested");
    let output = dir.0.join("good.zip");
    write_zip(&package, &output, 0).unwrap();
    let sidecar = fs::read_to_string(dir.0.join("good.zip.sha256")).unwrap();
    assert_eq!(
        sidecar,
        format!("{}  good.zip\n", sha256_file(&output).unwrap())
    );
    safe_zip_members(&mut open_zip(&output).unwrap(), "Package").unwrap();
    assert!(safe_zip_members(&mut open_zip(&output).unwrap(), "Other").is_err());
    let again = dir.0.join("again.zip");
    write_zip(&package, &again, 0).unwrap();
    assert_eq!(
        fs::read(&output).unwrap(),
        fs::read(&again).unwrap(),
        "deterministic"
    );
    let write_raw = |name: &str, entries: &[(&str, bool)]| -> PathBuf {
        let path = dir.0.join(name);
        let mut writer = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        for (entry, link) in entries {
            let options = zip::write::SimpleFileOptions::default();
            if *link {
                writer.add_symlink(*entry, "target", options).unwrap();
            } else {
                writer.start_file(*entry, options).unwrap();
                writer.write_all(b"bad").unwrap();
            }
        }
        writer.finish().unwrap();
        path
    };
    let traversal = write_raw("bad.zip", &[("../escape.txt", false)]);
    assert!(safe_zip_members(&mut open_zip(&traversal).unwrap(), "Package").is_err());
    // Inside the expected root, so only the ".." component check refuses it.
    let inner = write_raw("inner.zip", &[("Package/../escape.txt", false)]);
    assert!(safe_zip_members(&mut open_zip(&inner).unwrap(), "Package").is_err());
    let link = write_raw("link.zip", &[("Package/link", true)]);
    assert!(safe_zip_members(&mut open_zip(&link).unwrap(), "Package").is_err());
    let stored = {
        let path = dir.0.join("stored.zip");
        let mut writer = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer.start_file("Package/data.txt", options).unwrap();
        writer.write_all(b"CRC-PAYLOAD-CRC-PAYLOAD").unwrap();
        writer.finish().unwrap();
        path
    };
    let mut corrupt = fs::read(&stored).unwrap();
    let at = corrupt
        .windows(11)
        .position(|w| w == b"CRC-PAYLOAD")
        .unwrap();
    corrupt[at] ^= 0x20;
    let crc = put(&dir.0.join("crc.zip"), &corrupt);
    let error = safe_zip_members(&mut open_zip(&crc).unwrap(), "Package").unwrap_err();
    assert!(error.contains("CRC"), "{error}");
    assert_eq!(civil(315_532_800), (1980, 1, 1, 0, 0, 0));
    assert_eq!(civil(1_700_000_000), (2023, 11, 14, 22, 13, 20));
}

#[test]
fn release_helpers_normalize_line_endings() {
    assert_eq!(normalized(b"a\r\nb\r\n"), b"a\nb\n");
    assert_eq!(normalized(b"a\rb"), b"a\rb");
}

#[test]
fn ui_contract_json_matches_linux_builder_view() {
    // linux_native_build.rs stages the receipt this JSON names; keep its shape.
    let exports = ui_core_exports();
    let mut sorted = exports.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(exports, sorted, "ui exports stay sorted and unique");
    let identity = ui_core_identity();
    for key in [
        "content_abi",
        "editor_abi",
        "popup_abi",
        "state_bytes",
        "transcript_abi",
        "transcript_capabilities",
        "transcript_request_bytes",
        "transcript_reply_bytes",
        "exports",
    ] {
        assert!(identity.contains_key(key), "{key}");
    }
    for (name, _) in ui_core_constant_exports() {
        assert!(exports.contains(&name), "{name} constant is not an export");
    }
}

fn repository() -> PathBuf {
    std::env::var_os("NARWHAL_SOURCE_TEST_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(pure_gate::project_root)
}

#[test]
fn windows_release_cli_has_no_observer_stage() {
    let dir = scratch();
    let arg = |p: &Path| p.to_string_lossy().into_owned();
    let (source, native, observer, core) = (
        dir.0.join("s"),
        dir.0.join("n"),
        dir.0.join("o"),
        dir.0.join("c"),
    );
    let app = dir.0.join("app");
    let code = crate::windows_assemble::main(&[
        "stage-observer".into(),
        arg(&source),
        arg(&native),
        arg(&app),
        arg(&observer),
        arg(&core),
    ]);
    assert_eq!(
        code, 2,
        "the retired observer stage is not a release subcommand"
    );
    assert!(!app.join("narwhal3d/native/document-observer").exists());
}

#[test]
fn legacy_portable_verifier_and_exe_wrapper_are_retired() {
    // The exact release (`verify-exact`) is the only Windows package verifier.
    let dir = scratch();
    let release = dir.0.join("Narwhal_3D-0.4.99-Windows-x86_64.zip");
    put(&release, b"PK");
    let code = crate::windows_assemble::main(&[
        "verify".into(),
        release.to_string_lossy().into_owned(),
        "--expected-version".into(),
        "0.4.99".into(),
        "--expected-source-revision".into(),
        "0".repeat(40),
    ]);
    assert_eq!(
        code, 2,
        "the legacy portable-ZIP verifier is not a release subcommand"
    );
    assert!(
        !repository().join("packaging/windows/portable").exists(),
        "the portable-EXE wrapper was retired with the legacy bundle"
    );
}

// ---------------- native host (A3) ----------------

#[test]
fn host_marker_is_the_hosts_own_release_literal() {
    let host =
        fs::read_to_string(repository().join("native/narwhal_host/src/build_features.rs")).unwrap();
    let host = host.as_str();
    let literal = std::str::from_utf8(HOST_BUILD_FEATURES_MARKER).unwrap();
    assert!(host.contains(&format!("pub const RELEASE_MARKER: &str = \"{literal}\";")));
    // Only the exact + dialogs configuration emits the release literal.
    let arm = format!(
        "#[cfg(all(feature = \"exact\", feature = \"dialogs\"))]\npub const MARKER: &str = \"{literal}\";"
    );
    assert!(host.contains(&arm));
    assert_eq!(host.matches(literal).count(), 2);
}
