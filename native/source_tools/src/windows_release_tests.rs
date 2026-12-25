//! Windows release verifier/assembler contracts (ported from
//! spike/test_windows_release.py and the Windows halves of the release suites).
//! `tests/windows_release_mutations.rs` recompiles real faults against these.
use super::*;
use crate::windows_assemble::*;
use std::process::Command;

fn scratch() -> Scratch {
    Scratch::new(&std::env::temp_dir(), "nw-windows-release-test-").unwrap()
}
fn put(path: &Path, data: &[u8]) -> PathBuf {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
    path.to_path_buf()
}
fn sha(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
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
fn application_core_required_paths_copies_and_source_receipt() {
    let dir = scratch();
    let root = &dir.0;
    put(&root.join(MANIFEST), b"{}");
    let all = required();
    validate_paths(root, &all).unwrap();
    for relative in [
        native_component_path("narwhal_application_core.dll").to_owned(),
        APPLICATION_CORE_ADJACENT.to_owned(),
        APPLICATION_CORE_SOURCE.to_owned(),
        format!("app/{APPLICATION_CORE_LICENSE}"),
    ] {
        let mut paths = all.clone();
        paths.remove(&relative);
        assert!(validate_paths(root, &paths).is_err(), "{relative} optional");
    }
    let runtime = put(
        &root.join(native_component_path("narwhal_application_core.dll")),
        &app_pe(&[], &[]),
    );
    let adjacent = put(&root.join(APPLICATION_CORE_ADJACENT), &app_pe(&[], &[]));
    verify_application_core_copies(root).unwrap();
    put(&adjacent, &app_pe(&[("narwhal_session_abi", 2)], &[]));
    assert!(verify_application_core_copies(root).is_err());
    fs::remove_file(&adjacent).unwrap();
    assert!(verify_application_core_copies(root).is_err());
    let source = app_source(root);
    let receipt = json!({"inputs": source_inventory(&source, "application_core").unwrap(),
                         "sha256": sha256_file(&runtime).unwrap(), "abi": 1, "history_abi": 1});
    let path = root.join(APPLICATION_CORE_SOURCE);
    put(&path, receipt.to_string().as_bytes());
    verify_application_core_source(root, &source).unwrap();
    let mut metadata_only = receipt.clone();
    metadata_only.as_object_mut().unwrap().remove("history_abi");
    put(&path, metadata_only.to_string().as_bytes());
    assert!(verify_application_core_source(root, &source).is_err());
    for (key, value) in [
        ("inputs", json!({})),
        ("sha256", json!("0".repeat(64))),
        ("abi", json!(2)),
        ("history_abi", json!(2)),
    ] {
        let mut damaged = receipt.clone();
        damaged[key] = value;
        put(&path, damaged.to_string().as_bytes());
        assert!(
            verify_application_core_source(root, &source).is_err(),
            "{key}"
        );
    }
    put(&path, receipt.to_string().as_bytes());
    put(&source.join("native/command_core/src/lib.rs"), b"changed");
    assert!(
        verify_application_core_source(root, &source).is_err(),
        "stale inputs"
    );
    fs::remove_file(&path).unwrap();
    assert!(verify_application_core_source(root, &source).is_err());
}

#[test]
fn application_core_native_record_and_manifest_branch() {
    let dir = scratch();
    let root = &dir.0;
    let runtime = put(
        &root.join(native_component_path("narwhal_application_core.dll")),
        &app_pe(&[], &[]),
    );
    put(&root.join(APPLICATION_CORE_ADJACENT), &app_pe(&[], &[]));
    let source = app_source(root);
    let record = native_record(root, &source, "narwhal_application_core.dll").unwrap();
    assert_eq!(
        record,
        json!({"size": fs::metadata(&runtime).unwrap().len(), "sha256": sha256_file(&runtime).unwrap(),
               "abi": 1, "history_abi": 1, "exports": application_core_expected_exports(),
               "machine": "pe32plus-x86-64"})
    );
    verify_native_component(root, &source, "narwhal_application_core.dll", &record).unwrap();
    let mut exports = application_core_expected_exports();
    exports.remove(0);
    for (key, value) in [
        ("abi", json!(2)),
        ("history_abi", json!(2)),
        ("exports", json!(exports)),
    ] {
        for omit in [true, false] {
            let mut damaged = record.clone();
            if omit {
                damaged.as_object_mut().unwrap().remove(key);
            } else {
                damaged[key] = value.clone();
            }
            assert!(
                verify_native_component(root, &source, "narwhal_application_core.dll", &damaged)
                    .is_err(),
                "{key} omit={omit}"
            );
        }
    }
}

#[test]
fn source_replacement_preserves_generated_libraries_and_copies_license() {
    let dir = scratch();
    let (source, package) = (dir.0.join("source"), dir.0.join("package"));
    put(&source.join("narwhal3d/__init__.py"), b"# source");
    for name in ["launch", "licenses"] {
        fs::create_dir_all(source.join(name)).unwrap();
    }
    for name in SOURCE_FILES {
        put(&source.join(name), b"source");
    }
    put(
        &source.join("native/application_core/OPENNURBS_LICENSE"),
        b"maintained license",
    );
    let app = put(&package.join(APPLICATION_CORE_ADJACENT), &app_pe(&[], &[]));
    let ui = put(&package.join(UI_CORE_ADJACENT), b"ui library");
    put(&package.join("app/narwhal3d/stale.py"), b"stale");
    replace_public_source(&package, &source).unwrap();
    assert_eq!(fs::read(&app).unwrap(), app_pe(&[], &[]));
    assert_eq!(fs::read(&ui).unwrap(), b"ui library");
    assert!(!package.join("app/narwhal3d/stale.py").exists());
    assert_eq!(
        fs::read(package.join("app").join(APPLICATION_CORE_LICENSE)).unwrap(),
        b"maintained license"
    );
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
fn ui_core_copies_source_record_and_manifest_branch() {
    let dir = scratch();
    let root = &dir.0.join("package");
    let source = ui_source(&dir.0);
    let runtime = put(
        &root.join(native_component_path("narwhal_ui_core.dll")),
        &ui_pe(&[], &[], false),
    );
    let adjacent = put(&root.join(UI_CORE_ADJACENT), &ui_pe(&[], &[], false));
    ui_receipt(runtime.parent().unwrap(), &source);
    let identity = ui_core_record(root, &source).unwrap();
    let mut expected = ui_core_identity();
    expected.insert("machine".into(), json!("pe32plus-x86-64"));
    assert_eq!(identity, Value::Object(expected));
    let record = native_record(root, &source, "narwhal_ui_core.dll").unwrap();
    let mut assembled = identity.clone();
    assembled["size"] = json!(fs::metadata(&runtime).unwrap().len());
    assembled["sha256"] = json!(sha256_file(&runtime).unwrap());
    assert_eq!(record, assembled);
    verify_native_component(root, &source, "narwhal_ui_core.dll", &record).unwrap();
    for key in identity.as_object().unwrap().keys() {
        let mut damaged = record.clone();
        damaged.as_object_mut().unwrap().remove(key);
        assert!(
            verify_native_component(root, &source, "narwhal_ui_core.dll", &damaged).is_err(),
            "{key}"
        );
    }
    put(
        &source.join("native/ui_core/src/popup.rs"),
        b"source changed",
    );
    assert!(
        ui_core_record(root, &source).is_err(),
        "stale source receipt"
    );
    ui_receipt(runtime.parent().unwrap(), &source);
    ui_core_record(root, &source).unwrap();
    put(&adjacent, b"different");
    assert!(ui_core_record(root, &source).is_err());
    fs::remove_file(&adjacent).unwrap();
    assert!(ui_core_record(root, &source).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&runtime, &adjacent).unwrap();
        assert!(ui_core_record(root, &source).is_err());
    }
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

#[test]
fn pure_core_manifest_identity_is_rechecked_and_assembly_refuses() {
    let dir = scratch();
    let root = &dir.0;
    let path = put(
        &root.join(native_component_path("narwhal_pure_core.dll")),
        &pure_pe(&[], ""),
    );
    let record = native_record(root, root, "narwhal_pure_core.dll").unwrap();
    assert_eq!(record["exports"], json!(identity_of(pure_names()).exports));
    verify_native_component(root, root, "narwhal_pure_core.dll", &record).unwrap();
    for field in ["parse_abi", "exports", "abi", "machine"] {
        let mut damaged = record.clone();
        damaged.as_object_mut().unwrap().remove(field);
        let error =
            verify_native_component(root, root, "narwhal_pure_core.dll", &damaged).unwrap_err();
        assert!(error.contains("parser manifest"), "{field}: {error}");
    }
    for missing in [
        "narwhal_pure_core_conic_net_v1",
        "narwhal_pure_core_divide_polyline_v1",
    ] {
        put(&path, &pure_pe(&[], missing));
        assert!(
            native_record(root, root, "narwhal_pure_core.dll").is_err(),
            "{missing}"
        );
    }
    put(
        &path,
        &pure_pe(&[("narwhal_pure_core_dxf_owned_abi_version", 1)], ""),
    );
    assert!(native_record(root, root, "narwhal_pure_core.dll").is_err());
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
    assert_eq!(required.len(), 73);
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
    assert_eq!(
        native_component_path("narwhal_automation.dll"),
        "app/runtime/windows-x86_64/bin/narwhal_automation.dll"
    );
    assert!(!NATIVE_COMPONENT_PATHS
        .iter()
        .any(|(n, _)| *n == "narwhal-automation.exe"));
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

#[test]
fn required_paths_generated_files_and_forbidden_payload() {
    let dir = scratch();
    let root = &dir.0;
    put(&root.join(MANIFEST), b"{}");
    let base = required();
    validate_paths(root, &base).unwrap();
    let generated: BTreeSet<&str> = GENERATED_PACKAGE_FILES.into_iter().collect();
    assert_eq!(
        generated,
        BTreeSet::from([
            "narwhal3d/native/narwhal_application_core.dll",
            "narwhal3d/native/narwhal_ui_core.dll",
            "narwhal3d/native/narwhal_geometry_core.dll",
            "narwhal3d/native/narwhal_platform_core.dll",
            "narwhal3d/native/narwhal_pure_core.dll",
            "narwhal3d/native/narwhal_selection_core.dll",
        ])
    );
    for path in [
        "app/runtime/windows-x86_64/bin/narwhal_cdr_core.dll",
        "app/runtime/windows-x86_64/bin/narwhal-converter-supervisor.exe",
        "app/runtime/windows-x86_64/bin/narwhal-cdr-multiversion.exe",
        "app/runtime/windows-x86_64/bin/narwhal-document-core.exe",
        "app/runtime/windows-x86_64/bin/narwhal_ui_core.dll",
        "app/runtime/windows-x86_64/bin/ui-core-source.json",
        "app/narwhal3d/native/narwhal_ui_core.dll",
        "app/narwhal3d/native/narwhal_geometry_core.dll",
        "app/narwhal3d/native/narwhal_platform_core.dll",
        "app/narwhal3d/native/narwhal_pure_core.dll",
        "app/narwhal3d/native/narwhal_selection_core.dll",
        "Narwhal3D.exe",
        "Narwhal3D.cmd",
        "README-FIRST.txt",
        "app/runtime/windows-x86_64/bin/narwhal-host.exe",
        "app/licenses/GPL-3.0-or-later.txt",
        "app/licenses/OCP-Apache-2.0.txt",
        "app/licenses/OCCT-exception-1.0.txt",
        "windows-release-manifest.json",
        "app/licenses/PictureTrace-Rust-Dependencies.txt",
        "app/licenses/VectorCraft-MIT.txt",
        "app/licenses/VectorCraft-Apache-2.0.txt",
        "app/licenses/VectorCraft-NOTICE.txt",
        "app/licenses/Library-Rust-Dependencies.txt",
        "app/licenses/Native-Rust-Dependencies.txt",
        "app/licenses/application_core-OPENNURBS.txt",
    ] {
        assert!(base.contains(path), "{path} not required");
    }
    // A3: a native-host release requires no Blender runtime, bundled Python or bootstrap,
    // and refuses a stale Blender runtime outright.
    for retired in [
        "runtime/blender.exe",
        "runtime/5.2/python/bin/python.exe",
        "app/launch/bootstrap.py",
        "app/narwhal3d/__init__.py",
        "app/licenses/CPython-PSF-License.txt",
    ] {
        assert!(!base.contains(retired), "{retired} still required");
    }
    for stale in ["runtime/blender.exe", "runtime/5.2/python/bin/python.exe"] {
        let mut paths = base.clone();
        paths.insert(stale.into());
        let err = validate_paths(root, &paths).unwrap_err();
        assert!(err.contains("retired Blender runtime"), "{stale}: {err}");
    }
    for bad in [
        "runtime/blender.pdb",
        "app/launch/__pycache__/open_arg.pyc",
        "runtime/makesrna.exe",
        concat!("bug_", "reports/private.txt"),
    ] {
        let mut paths = base.clone();
        paths.insert(bad.into());
        assert!(validate_paths(root, &paths).is_err(), "admitted {bad}");
    }
    assert_eq!(
        EXACT_SAVE_HELPER,
        "app/narwhal3d/kernel/bin/brep_writer-win32-amd64.exe"
    );
    assert!(base.contains(EXACT_SAVE_LICENSE));
    for bad in [
        "app/narwhal3d/kernel/bin/helper.exe",
        "app/narwhal3d/kernel/bin/brep_writer-win32-amd64.exe.bak",
        "app/narwhal3d/kernel/bin/nested/brep_writer-win32-amd64.exe",
        "app/narwhal3d/kernel/bin/.gitignore",
        "app/other/kernel/bin/brep_writer-win32-amd64.exe",
        concat!("app/narwhal3d/kernel/brep_", "writer.cpp"),
    ] {
        let mut paths = base.clone();
        paths.insert(bad.into());
        assert!(
            validate_paths(root, &paths).is_err(),
            "admitted kernel payload {bad}"
        );
    }
    for needed in [DOCUMENT_OBSERVER_LIBRARY, DOCUMENT_OBSERVER_RECEIPT] {
        let mut paths = base.clone();
        paths.remove(needed);
        assert!(validate_paths(root, &paths).is_err(), "{needed} optional");
    }
    fs::remove_file(root.join(MANIFEST)).unwrap();
    assert!(
        validate_paths(root, &base).is_err(),
        "manifest file optional"
    );
}

#[test]
fn package_completeness_contract() {
    let names: BTreeSet<&str> = NATIVE_COMPONENT_PATHS.iter().map(|(n, _)| *n).collect();
    assert_eq!(
        names,
        BTreeSet::from([
            "narwhal_cdr_core.dll",
            "narwhal_geometry_core.dll",
            "narwhal_platform_core.dll",
            "narwhal_pure_core.dll",
            "narwhal_selection_core.dll",
            "narwhal-converter-supervisor.exe",
            "narwhal-cdr-multiversion.exe",
            "narwhal-document-core.exe",
            "narwhal-welcome.exe",
            "narwhal_automation.dll",
            "narwhal_application_core.dll",
            "narwhal_ui_core.dll",
            "narwhal-picture-trace.exe",
            "narwhal-library-core.exe",
            "narwhal-host.exe",
        ])
    );
    assert_eq!(SOURCE_DIRECTORIES, ["narwhal3d", "launch", "licenses"]);
    assert_eq!(SOURCE_ROOTS, SOURCE_DIRECTORIES);
    assert_eq!(
        SOURCE_FILES,
        [
            "LICENSE",
            "THIRD_PARTY_NOTICES",
            "CHANGELOG.md",
            "STATUS.md"
        ]
    );
    assert_eq!(
        EXCLUDED_COMPONENTS,
        ["optional-converters", "installer-file-associations"]
    );
    assert_eq!(FORMAT, "portable-zip");
    assert_eq!(PLATFORM, "windows-x86_64");
    let cli = include_str!("windows_assemble.rs");
    for flag in [
        "\"--exact-save-helper-dir\"",
        "\"--document-observer-dir\"",
        "\"--engineering-zip\"",
    ] {
        assert!(cli.contains(flag), "{flag}");
    }
    assert_eq!(
        crate::windows_assemble::main(&["assemble".into(), "--version".into(), "0.4.6".into()]),
        2
    );
}

// ---------------- exact-save helper & observer records ----------------

#[test]
fn exact_save_helper_record_binding() {
    let dir = scratch();
    let fixture = &dir.0;
    let helper_bytes = [b"MZ".as_slice(), EXACT_SAVE_PROTOCOL.as_bytes(), b" helper"].concat();
    let helper = put(&fixture.join(EXACT_SAVE_HELPER), &helper_bytes);
    let license = put(&fixture.join(EXACT_SAVE_LICENSE), b"openNURBS license\n");
    let record = json!({"size": helper_bytes.len(), "sha256": sha(&helper_bytes),
                        "license_sha256": sha256_file(&license).unwrap(), "protocol": null});
    verify_exact_save_helper(fixture, &record).unwrap();
    let mut tampered = helper_bytes.clone();
    *tampered.last_mut().unwrap() = b'X';
    put(&helper, &tampered);
    assert!(
        verify_exact_save_helper(fixture, &record).is_err(),
        "tampered helper"
    );
    let identity_less = b"MZ no protocol identity";
    put(&helper, identity_less);
    let mut relabelled = record.clone();
    relabelled["size"] = json!(identity_less.len());
    relabelled["sha256"] = json!(sha(identity_less));
    assert!(
        verify_exact_save_helper(fixture, &relabelled).is_err(),
        "no ONBREP identity"
    );
    put(&helper, &helper_bytes);
    fs::remove_file(&license).unwrap();
    assert!(
        verify_exact_save_helper(fixture, &record).is_err(),
        "no license"
    );
    put(&license, b"openNURBS license\n");
    assert!(
        verify_exact_save_helper(fixture, &Value::Null).is_err(),
        "no record"
    );
    let mut wrong_license = record.clone();
    wrong_license["license_sha256"] = json!("0".repeat(64));
    assert!(
        verify_exact_save_helper(fixture, &wrong_license).is_err(),
        "license hash"
    );
    let mut wrong_protocol = record.clone();
    wrong_protocol["protocol"] = json!("brep_writer ONBREP 2");
    assert!(
        verify_exact_save_helper(fixture, &wrong_protocol).is_err(),
        "protocol"
    );
    let mut named = record.clone();
    named["protocol"] = json!("brep_writer ONBREP 1 opennurbs 8");
    verify_exact_save_helper(fixture, &named).unwrap();
}

#[test]
fn document_observer_record_binding() {
    let dir = scratch();
    let fixture = &dir.0;
    let library = put(&fixture.join(DOCUMENT_OBSERVER_LIBRARY), b"MZ observer");
    put(&fixture.join(DOCUMENT_OBSERVER_RECEIPT), b"{}\n");
    let record = json!({"sha256": sha256_file(&library).unwrap()});
    let good = |_: &Path| -> R<Vec<String>> { Ok(vec![DOCUMENT_OBSERVER_EXPORT.into()]) };
    let other = |_: &Path| -> R<Vec<String>> { Ok(vec!["PyInit_other".into()]) };
    verify_document_observer(fixture, &record, &good).unwrap();
    assert!(verify_document_observer(fixture, &Value::Null, &good).is_err());
    assert!(verify_document_observer(fixture, &json!({"sha256": "0".repeat(64)}), &good).is_err());
    assert!(verify_document_observer(fixture, &record, &other).is_err());
    assert!(
        verify_document_observer(fixture, &record, &real_exports).is_err(),
        "not a PE"
    );
    fs::remove_file(&library).unwrap();
    assert!(verify_document_observer(fixture, &record, &good).is_err());
}

#[test]
fn directory_verification_binds_observer_helper_and_every_component() {
    // The verifier source itself must route each record through its binding check.
    let text = include_str!("windows_release.rs");
    let body = &text[text.find("pub fn verify_directory(").unwrap()..];
    let body = &body[..body.find("\n}\n").unwrap()];
    for needle in [
        "verify_document_observer(",
        "&components[DOCUMENT_OBSERVER_RECORD]",
        "verify_exact_save_helper(root, &manifest[\"exact_save_helper\"])",
        "verify_native_component(root, expected.source_root, filename, &components[filename])",
        "verify_application_core_copies(root)",
        "verify_application_core_source(root, expected.source_root)",
        "manifest[\"host_binary_sha256\"]",
        "windows_packaged_native_host",
        "verify_public_source(",
        ".chain([DOCUMENT_OBSERVER_RECORD])",
    ] {
        assert!(body.contains(needle), "verify_directory lacks {needle}");
    }
}

// ---------------- assembler ----------------

#[test]
fn launcher_version_identity() {
    let dir = scratch();
    let launcher = put(
        &dir.0.join("Narwhal3D.exe"),
        &[
            b"MZ".to_vec(),
            utf16le("NARWHAL3D_VERSION"),
            utf16le("NARWHAL3D_PACKAGE_PATH"),
            utf16le("0.4.6"),
        ]
        .concat(),
    );
    validate_launcher_version(&launcher, "0.4.6").unwrap();
    assert!(validate_launcher_version(&launcher, "0.4.4").is_err());
    assert!(validate_preview_version("0.4.6").is_ok());
    assert!(validate_preview_version("0.4.6-rc.1").is_ok());
    for bad in ["0.5.0", "1.0.0", "0.4.06", "0.4", "0.4.6\n", "0.4.6-"] {
        assert!(validate_preview_version(bad).is_err(), "{bad:?}");
    }
}

fn public_source(root: &Path) -> PathBuf {
    let source = root.join("source");
    put(&source.join("narwhal3d/__init__.py"), b"# public source\n");
    fs::create_dir_all(source.join("launch")).unwrap();
    fs::create_dir_all(source.join("licenses")).unwrap();
    put(
        &source.join("native/application_core/OPENNURBS_LICENSE"),
        b"ordinal license\n",
    );
    for name in SOURCE_FILES {
        put(&source.join(name), format!("{name}\n").as_bytes());
    }
    source
}

#[test]
fn source_package_private_payload_is_refused_not_deleted() {
    let dir = scratch();
    let source = public_source(&dir.0);
    validate_source_package(&source).unwrap();
    for payload in [
        "kernel/bin/helper.exe",
        "kernel/bin/nested/helper.exe",
        EXCLUDED_SOURCE_FILE,
    ] {
        let poisoned = put(&source.join("narwhal3d").join(payload), b"private payload");
        assert!(
            validate_source_package(&source).is_err(),
            "accepted {payload}"
        );
        fs::remove_file(&poisoned).unwrap();
    }
    let poisoned = put(
        &source.join("narwhal3d/kernel/bin/helper.exe"),
        b"private payload",
    );
    assert!(replace_public_source(&dir.0.join("poisoned-package"), &source).is_err());
    assert!(poisoned.exists(), "source payload must not be deleted");
}

#[test]
fn forbidden_payload_removal_keeps_kernel_bin_and_drops_caches() {
    let dir = scratch();
    let package = &dir.0.join("package");
    let kept = put(&package.join("app/narwhal3d/kernel/bin/keep.exe"), b"MZ");
    let pyc = put(
        &package.join("app/narwhal3d/__pycache__/x.cpython-313.pyc"),
        b"x",
    );
    let pdb = put(&package.join("runtime/blender.PDB"), b"x");
    let tool = put(&package.join("runtime/makesdna.exe"), b"x");
    remove_forbidden_payload(package).unwrap();
    assert!(
        kept.is_file(),
        "kernel/bin payload is no longer silently deleted"
    );
    assert!(!pyc.exists() && !pyc.parent().unwrap().exists() && !pdb.exists() && !tool.exists());
}

fn helper_dir(root: &Path) -> (PathBuf, Value, Vec<u8>) {
    let helper = root.join("helper");
    let bytes = [b"MZ".as_slice(), EXACT_SAVE_PROTOCOL.as_bytes(), b" helper"].concat();
    put(&helper.join(EXACT_SAVE_HELPER_NAME), &bytes);
    put(
        &helper.join(EXACT_SAVE_LICENSE_NAME),
        b"openNURBS license\n",
    );
    let record = json!({"size": bytes.len(), "sha256": sha(&bytes),
                        "license_sha256": sha(b"openNURBS license\n"), "protocol": null});
    (helper, record, bytes)
}

#[test]
fn exact_save_helper_installation() {
    let dir = scratch();
    let (helper, record, bytes) = helper_dir(&dir.0);
    let installed = dir.0.join("installed");
    fs::create_dir_all(installed.join("app")).unwrap();
    install_exact_save_helper(&installed, &helper, &record).unwrap();
    assert_eq!(fs::read(installed.join(EXACT_SAVE_HELPER)).unwrap(), bytes);
    assert_eq!(
        fs::read(installed.join(EXACT_SAVE_LICENSE)).unwrap(),
        b"openNURBS license\n"
    );
    let stale = dir.0.join("stale-package");
    put(&stale.join("app/narwhal3d/kernel/bin/stale.exe"), b"MZ");
    assert!(install_exact_save_helper(&stale, &helper, &record).is_err());
    let mismatched = dir.0.join("mismatched");
    fs::create_dir_all(mismatched.join("app")).unwrap();
    let mut wrong = record.clone();
    wrong["sha256"] = json!("0".repeat(64));
    assert!(install_exact_save_helper(&mismatched, &helper, &wrong).is_err());
    put(
        &helper.join(EXACT_SAVE_HELPER_NAME),
        b"not a Windows program",
    );
    assert!(validate_exact_save_helper(&helper)
        .unwrap_err()
        .contains("not a Windows executable"));
    put(&helper.join(EXACT_SAVE_HELPER_NAME), b"MZ");
    fs::remove_file(helper.join(EXACT_SAVE_LICENSE_NAME)).unwrap();
    assert!(validate_exact_save_helper(&helper).is_err());
}

#[test]
fn exact_save_helper_executes_under_wine_when_available() {
    let available = |tool: &str| {
        Command::new("sh")
            .args(["-c", &format!("command -v {tool}")])
            .output()
            .is_ok_and(|o| o.status.success())
    };
    if !available("x86_64-w64-mingw32-g++") || !available("wine") {
        println!("SKIP wine execution of the exact-save helper (mingw or wine unavailable)");
        return;
    }
    let dir = scratch();
    // Private prefix: never the user's default, never desktop associations.
    std::env::set_var("WINEPREFIX", dir.0.join("wine-prefix"));
    std::env::set_var("WINEDEBUG", "-all");
    std::env::set_var("WINEDLLOVERRIDES", "winemenubuilder.exe=d");
    let build = |name: &str, body: &str| -> PathBuf {
        let folder = dir.0.join(name);
        put(&folder.join("helper.cpp"), body.as_bytes());
        let status = Command::new("x86_64-w64-mingw32-g++")
            .args([
                "-O2",
                "-static",
                "-static-libgcc",
                "-static-libstdc++",
                "-o",
            ])
            .arg(folder.join(EXACT_SAVE_HELPER_NAME))
            .arg(folder.join("helper.cpp"))
            .status()
            .unwrap();
        assert!(status.success());
        put(&folder.join(EXACT_SAVE_LICENSE_NAME), b"license\n");
        folder
    };
    let good = build("wine", "#include <cstdio>\n#include <cstring>\nint main(int argc, char** argv) {\n  if (argc == 2 && std::strcmp(argv[1], \"--version\") == 0) {\n    std::puts(\"brep_writer ONBREP 1 opennurbs 8\");\n    return 0;\n  }\n  return 2;\n}\n");
    let record = validate_exact_save_helper(&good).unwrap();
    let wrong = build(
        "wrong",
        "#include <cstdio>\nint main() { std::puts(\"not the helper\"); return 0; }\n",
    );
    let refused = validate_exact_save_helper(&wrong);
    let _ = Command::new("wineserver").arg("-k").status();
    // A host whose wine cannot start a program reports None (not executed), never a protocol.
    if record["protocol"].is_null() {
        println!("SKIP wine could not execute the helper on this host");
        return;
    }
    assert_eq!(
        record["protocol"],
        json!("brep_writer ONBREP 1 opennurbs 8")
    );
    assert!(refused.is_err());
}

fn observer_fixture(root: &Path, platform_host: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let source = root.join("source");
    for (relative, data) in [
        (
            "native/document_observer/observer.cpp",
            b"observer\n".as_slice(),
        ),
        ("narwhal3d/native_object_registry.py", b"registry\n"),
        ("narwhal3d/native_document_observer.py", b"loader\n"),
    ] {
        put(&source.join(relative), data);
    }
    let native = root.join("runtime-bin");
    let core = put(&native.join("narwhal_application_core.dll"), b"core");
    let observer = root.join("stage-input");
    put(
        &observer.join("_narwhal_document_observer.pyd"),
        b"observer-pyd",
    );
    let receipt = json!({
        "upstream_sdist_sha256": OBSERVER_SDIST, "scope": "fixture", "pid": 1,
        "source_sha256": sha(b"observer\n"),
        "host": {"version": "8.35.0", "sha256": platform_host,
                 "cache_tag": "cpython-313", "soabi": "cp313-win_amd64", "extension": "fixture"},
        "entries": [{"label": "control", "status": "GREEN", "sha256": sha(b"observer-pyd"), "library": "x"},
                    {"label": "restored", "status": "GREEN", "sha256": sha(b"observer-pyd"), "library": "x"}],
        "integration": {"loader": {"status": "GREEN"}, "registry": {"status": "GREEN"},
                        "core_sha256": sha(b"core"), "adapter_sha256": sha(b"registry\n"),
                        "loader_sha256": sha(b"loader\n")},
    });
    put(&observer.join("build.json"), receipt.to_string().as_bytes());
    (source, native, observer, core)
}

#[test]
fn observer_staging_is_platform_bound_and_relocation_safe() {
    let dir = scratch();
    let windows_host = OBSERVER_HOSTS[1].1;
    let (source, native, observer, core) = observer_fixture(&dir.0, windows_host);
    let app = dir.0.join("app");
    let record = stage_observer(
        &source,
        &native,
        &app,
        PLATFORM,
        Some(&observer),
        Some(&core),
    )
    .unwrap();
    assert_eq!(record["sha256"], json!(sha(b"observer-pyd")));
    let staged = app.join("narwhal3d/native/document-observer");
    assert_eq!(
        fs::read(staged.join("_narwhal_document_observer.pyd")).unwrap(),
        b"observer-pyd"
    );
    let build: Value =
        serde_json::from_slice(&fs::read(staged.join("build.json")).unwrap()).unwrap();
    assert!(build.get("pid").is_none() && build.get("scope").is_none());
    assert_eq!(build["host"]["sha256"], json!(windows_host));
    assert!(build["host"].get("extension").is_none());
    assert_eq!(
        build["entries"][0],
        json!({"label": "control", "status": "GREEN", "sha256": sha(b"observer-pyd")})
    );
    assert!(
        stage_observer(
            &source,
            &native,
            &app,
            PLATFORM,
            Some(&observer),
            Some(&core)
        )
        .is_err(),
        "destination exists"
    );
    // The staged platform is load-bearing: a Linux stage of the Windows pair is refused.
    let wrong = dir.0.join("wrong-app");
    assert!(stage_observer(
        &source,
        &native,
        &wrong,
        "linux-x86_64",
        Some(&observer),
        Some(&core)
    )
    .is_err());
    assert!(!wrong.join("narwhal3d/native/document-observer").exists());
    put(&core, b"other core");
    assert!(stage_observer(
        &source,
        &native,
        &dir.0.join("app2"),
        PLATFORM,
        Some(&observer),
        Some(&core)
    )
    .is_err());
    put(&core, b"core");
    put(
        &source.join("narwhal3d/native_document_observer.py"),
        b"edited loader\n",
    );
    assert!(stage_observer(
        &source,
        &native,
        &dir.0.join("app3"),
        PLATFORM,
        Some(&observer),
        Some(&core)
    )
    .is_err());
}

#[test]
fn assembler_stages_observer_through_package_paths() {
    let dir = scratch();
    let (source, _, observer, _) = observer_fixture(&dir.0, OBSERVER_HOSTS[1].1);
    let package = dir.0.join("package");
    put(
        &package.join(native_component_path("narwhal_application_core.dll")),
        b"core",
    );
    let record = stage_document_observer(&package, &source, &observer).unwrap();
    assert_eq!(record["sha256"], json!(sha(b"observer-pyd")));
    assert!(package.join(DOCUMENT_OBSERVER_LIBRARY).is_file());
    assert!(package.join(DOCUMENT_OBSERVER_RECEIPT).is_file());
}

#[test]
fn manifest_records_observer_helper_and_exclusions() {
    let dir = scratch();
    let source = public_source(&dir.0);
    put(
        &source.join("packaging/windows/narwhal3d_launcher.c"),
        b"// launcher\n",
    );
    let pkg = dir.0.join("manifest-package");
    put(
        &pkg.join(native_component_path("narwhal-host.exe")),
        b"host",
    );
    put(&pkg.join("Narwhal3D.exe"), b"launcher");
    let observer = json!({"sha256": "f".repeat(64), "qualification": "x"});
    let (_, exact, _) = helper_dir(&dir.0);
    write_manifest(
        &pkg,
        &source,
        "0.4.10",
        &"a".repeat(40),
        Map::new(),
        &observer,
        &exact,
    )
    .unwrap();
    let manifest: Value = serde_json::from_slice(&fs::read(pkg.join(MANIFEST)).unwrap()).unwrap();
    assert_eq!(manifest["native_components"]["document-observer"], observer);
    assert_eq!(manifest["exact_save_helper"], exact);
    assert_eq!(
        manifest["excluded_components"],
        json!(["optional-converters", "installer-file-associations"])
    );
    assert_eq!(
        manifest["validation"],
        json!({"windows_packaged_native_host": true,
        "physical_gpu_real_window": false, "code_signed": false})
    );
    assert_eq!(manifest["host_binary_sha256"], json!(sha(b"host")));
    assert!(manifest.get("runtime_source_revision").is_none());
    assert!(manifest.get("runtime_binary_sha256").is_none());
    assert_eq!(manifest["inventory"], json!(inventory(&pkg).unwrap()));
    assert!(manifest["inventory"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["path"] != json!(MANIFEST)));
}

#[test]
fn public_source_comparison_exempts_only_packaged_only_files() {
    let dir = scratch();
    let root = &dir.0;
    let app = root.join("app");
    let git_files: BTreeMap<&str, &[u8]> = BTreeMap::from([
        ("narwhal3d/__init__.py", b"# public\n".as_slice()),
        ("launch/bootstrap.py", b"# launch\n"),
        ("licenses/GPL-3.0-or-later.txt", b"gpl\n"),
        ("LICENSE", b"license\n"),
        ("THIRD_PARTY_NOTICES", b"notices\n"),
        ("CHANGELOG.md", b"changes\n"),
        ("STATUS.md", b"status\n"),
    ]);
    for (relative, data) in &git_files {
        put(&app.join(relative), data);
    }
    for relative in packaged_only_files() {
        put(&app.join(relative), b"packaged only\n");
    }
    for relative in GENERATED_PACKAGE_FILES {
        put(&app.join(relative), b"MZ generated\n");
    }
    let git = |_: &str, relative: &str| -> R<Vec<u8>> {
        git_files
            .get(relative)
            .map(|d| d.to_vec())
            .ok_or_else(|| format!("fatal: {relative}"))
    };
    let revision = "a".repeat(40);
    verify_public_source(root, &revision, &SOURCE_FILES, &mut { git }).unwrap();
    put(&app.join("launch/bootstrap.py"), b"edited\r\n");
    assert!(verify_public_source(root, &revision, &SOURCE_FILES, &mut { git }).is_err());
    put(&app.join("launch/bootstrap.py"), b"# launch\r\n");
    verify_public_source(root, &revision, &SOURCE_FILES, &mut { git }).unwrap();
    // The application-core license is compared to its maintained source, not exempted.
    let license = put(&app.join(APPLICATION_CORE_LICENSE), b"maintained license");
    let seen = std::cell::RefCell::new(Vec::new());
    let licensed = |revision: &str, relative: &str| -> R<Vec<u8>> {
        seen.borrow_mut().push(format!("{revision}:{relative}"));
        if relative == "native/application_core/OPENNURBS_LICENSE" {
            Ok(b"maintained license".to_vec())
        } else {
            git(revision, relative)
        }
    };
    verify_public_source(root, &revision, &[], &mut { licensed }).unwrap();
    assert!(seen.borrow().contains(&format!(
        "{revision}:native/application_core/OPENNURBS_LICENSE"
    )));
    put(&license, b"wrong license");
    assert!(verify_public_source(root, &revision, &[], &mut { licensed }).is_err());
}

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
    let root = safe_extract(&output, &dir.0.join("out")).unwrap();
    assert_eq!(fs::read(root.join("a/b.txt")).unwrap(), b"nested");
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
    assert!(safe_extract(&traversal, &dir.0.join("x")).is_err());
    // Inside the expected root, so only the ".." component check refuses it.
    let inner = write_raw("inner.zip", &[("Package/../escape.txt", false)]);
    assert!(safe_zip_members(&mut open_zip(&inner).unwrap(), "Package").is_err());
    let link = write_raw("link.zip", &[("Package/link", true)]);
    assert!(safe_zip_members(&mut open_zip(&link).unwrap(), "Package").is_err());
    let two = write_raw("two.zip", &[("A/x", false), ("B/y", false)]);
    assert!(safe_extract(&two, &dir.0.join("y")).is_err());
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
fn assembler_self_check_and_helpers() {
    self_check().unwrap();
    assert_eq!(normalized(b"a\r\nb\r\n"), b"a\nb\n");
    assert_eq!(normalized(b"a\rb"), b"a\rb");
    assert_eq!(suffix(".gitignore"), "");
    assert_eq!(suffix("x.PDB"), ".PDB");
    let dir = scratch();
    let site = dir.0.join("site");
    put(
        &site.join("rhino3dm-8.35.0.dist-info/METADATA"),
        b"Metadata-Version: 2.1\nName: rhino3dm\nVersion: 8.35.0\n",
    );
    put(
        &site.join("cadquery_ocp_novtk-8.dist-info/METADATA"),
        b"Name: cadquery_ocp_novtk\nVersion: 8.0.1.0.0\nVersion: 9\n",
    );
    assert_eq!(
        metadata_version(&site, "rhino3dm").as_deref(),
        Some("8.35.0")
    );
    assert_eq!(
        metadata_version(&site, "cadquery-ocp-novtk").as_deref(),
        Some("8.0.1.0.0")
    );
    assert_eq!(metadata_version(&site, "cadquery-ocp-proxy"), None);
    let crate_ = dir.0.join("native/document_core");
    put(&crate_.join("src/main.rs"), b"fn main(){}");
    put(&crate_.join("Cargo.toml"), b"[package]");
    put(&crate_.join("target/x"), b"ignored");
    let mut expected = Sha256::new();
    for (path, data) in [
        ("Cargo.toml", b"[package]".as_slice()),
        ("src/main.rs", b"fn main(){}"),
    ] {
        expected.update(path.as_bytes());
        expected.update(b"\0");
        expected.update(sha(data).as_bytes());
        expected.update(b"\n");
    }
    assert_eq!(
        document_core_source_aggregate(&dir.0).unwrap(),
        format!("{:x}", expected.finalize())
    );
}

#[test]
fn ui_contract_json_matches_linux_builder_view() {
    // scripts/build_linux_native.py loads the same JSON; keep its shape.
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
    assert_eq!(
        ui_core_source_path(),
        "app/runtime/windows-x86_64/bin/ui-core-source.json"
    );
}

fn repository() -> PathBuf {
    std::env::var_os("NARWHAL_SOURCE_TEST_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(pure_gate::project_root)
}

#[test]
fn pinned_protocols_are_those_of_their_producers() {
    let root = repository();
    let multiversion =
        fs::read_to_string(root.join("native/cdr_multiversion/src/main.rs")).unwrap();
    assert!(multiversion.contains(CDR_MULTIVERSION_PROTOCOL));
    let document = fs::read_to_string(root.join("native/document_core/src/lib.rs")).unwrap();
    assert!(document.contains(DOCUMENT_CORE_PROTOCOL));
}

#[test]
fn stage_observer_cli_stages_the_windows_pair_only() {
    let dir = scratch();
    let (source, native, observer, core) = observer_fixture(&dir.0, OBSERVER_HOSTS[1].1);
    let arg = |p: &Path| p.to_string_lossy().into_owned();
    let run = |app: &Path, observer: &Path| {
        crate::windows_assemble::main(&[
            "stage-observer".into(),
            arg(&source),
            arg(&native),
            arg(app),
            arg(observer),
            arg(&core),
        ])
    };
    let app = dir.0.join("app");
    assert_eq!(run(&app, &observer), 0);
    assert!(app
        .join("narwhal3d/native/document-observer/_narwhal_document_observer.pyd")
        .is_file());
    let linux = dir.0.join("linux");
    let (_, _, linux_observer, _) = observer_fixture(&linux, OBSERVER_HOSTS[0].1);
    let refused = dir.0.join("refused-app");
    assert_eq!(
        run(&refused, &linux_observer),
        2,
        "a Linux-qualified pair is not a Windows pair"
    );
    assert!(!refused.join("narwhal3d/native/document-observer").exists());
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

#[test]
fn native_host_component_requires_the_release_feature_marker() {
    let dir = scratch();
    let root = &dir.0;
    let path = root.join(native_component_path("narwhal-host.exe"));
    let partial = b"MZ....NARWHAL_HOST_BUILD_FEATURES_V1=exact;....".to_vec();
    put(&path, &partial);
    let record = |data: &[u8]| json!({"sha256": sha(data), "size": data.len()});
    let err =
        verify_native_component(root, root, "narwhal-host.exe", &record(&partial)).unwrap_err();
    assert!(err.contains("exact + dialogs"), "{err}");
    let mut release = b"MZ....".to_vec();
    release.extend_from_slice(HOST_BUILD_FEATURES_MARKER);
    put(&path, &release);
    verify_native_component(root, root, "narwhal-host.exe", &record(&release)).unwrap();
}

#[test]
fn assembler_stages_only_a_release_native_host() {
    let dir = scratch();
    let package = dir.0.join("pkg");
    let host = dir.0.join("narwhal-host.exe");
    put(&host, b"ELF NARWHAL_HOST_BUILD_FEATURES_V1=exact,dialogs;");
    assert!(crate::windows_assemble::copy_native_host(&package, &host)
        .unwrap_err()
        .contains("not a Windows executable"));
    put(&host, b"MZ NARWHAL_HOST_BUILD_FEATURES_V1=dialogs;");
    assert!(crate::windows_assemble::copy_native_host(&package, &host)
        .unwrap_err()
        .contains("exact + dialogs"));
    assert!(!package
        .join(native_component_path("narwhal-host.exe"))
        .exists());
    let mut good = b"MZ ".to_vec();
    good.extend_from_slice(HOST_BUILD_FEATURES_MARKER);
    put(&host, &good);
    crate::windows_assemble::copy_native_host(&package, &host).unwrap();
    assert_eq!(
        fs::read(package.join(native_component_path("narwhal-host.exe"))).unwrap(),
        good
    );
}

#[test]
fn assembler_refuses_an_engineering_zip_with_a_blender_runtime() {
    let text = include_str!("windows_assemble.rs");
    let body = &text[text.find("pub fn assemble(").unwrap()..];
    let body = &body[..body.find("\n}\n").unwrap()];
    let refusal = body.find("package.join(RETIRED_RUNTIME_DIR)").unwrap();
    assert!(refusal < body.find("let build = ||").unwrap());
    assert!(body.find("copy_native_host(&package").unwrap() > refusal);
    assert!(text.contains("\"--native-host\""));
}

#[test]
fn windows_builder_builds_the_release_native_host_not_blender() {
    let script =
        fs::read_to_string(repository().join("scripts/build_windows_preview.ps1")).unwrap();
    let lower = script.to_ascii_lowercase();
    for retired in ["blender", "bootstrap.py", "python.exe", "pip"] {
        assert!(!lower.contains(retired), "builder still mentions {retired}");
    }
    for needed in [
        "Build-Crate \"narwhal_host\" @(\"--features\", \"exact,dialogs\")",
        "if ($HostFeatures -ne $HostReleaseMarker)",
        "\"--build-features\"",
        std::str::from_utf8(HOST_BUILD_FEATURES_MARKER).unwrap(),
        "narwhal-host.exe",
        "--native-host",
    ] {
        assert!(script.contains(needed), "builder lacks {needed}");
    }
}
