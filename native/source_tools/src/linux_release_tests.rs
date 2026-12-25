//! Linux release verifier/assembler contracts, ported from
//! spike/test_linux_release.py, spike/test_package_completeness.py and the Linux
//! halves of scripts/test_release_{application_core,ui_core,automation,packages}.py,
//! spike/test_pure_core_packaging.py and spike/test_native_runtime_provenance.py.
//! `tests/linux_release_mutations.rs` recompiles real faults against these.
//! Tests named `repo_*` read the checkout and are skipped by the mutation copy.
use super::*;
use crate::linux_assemble::*;
use crate::ui_core_probe::*;
use crate::windows_assemble::{stage_observer, validate_observer, OBSERVER_SDIST};
use crate::windows_release::ui_core_exports;
use std::cell::RefCell;
use std::os::unix::fs::symlink;

const SO: &str = "libnarwhal_application_core.so";
const UI: &str = "libnarwhal_ui_core.so";

fn scratch() -> Scratch {
    Scratch::new(&std::env::temp_dir(), "nw-linux-release-test-").unwrap()
}
fn put(path: &Path, data: &[u8]) -> PathBuf {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let _ = fs::remove_file(path);
    fs::write(path, data).unwrap();
    path.to_path_buf()
}
/// Executable shell script at `path`, written by a child `cp` so THIS process never
/// holds a writable descriptor on it. MEASURED: writing it directly, a concurrent
/// test's fork inherits that descriptor until its exec, and executing the script
/// then fails with ETXTBSY ("Text file busy") -- 456/4800 runs across 16 threads,
/// 0/4800 written through a child. That was the intermittent failure of
/// `picture_tracer_must_actually_trace` and the command-session probe test.
fn script(path: &Path, body: &str) -> PathBuf {
    let source = put(
        &path.with_extension("script-source"),
        format!("#!/bin/sh\n{body}").as_bytes(),
    );
    let _ = fs::remove_file(path);
    let copied = std::process::Command::new("cp")
        .arg(&source)
        .arg(path)
        .status()
        .unwrap();
    assert!(copied.success(), "cp {} failed", path.display());
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    path.to_path_buf()
}
fn sha(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}
fn repo_root() -> PathBuf {
    pure_gate::project_root()
}
fn err<T: std::fmt::Debug>(result: R<T>) -> String {
    result.expect_err("mutation was accepted")
}

type RunFn = Box<dyn Fn(&[String], Option<&Env>) -> R<Out>>;

/// Fault-injecting host: every native effect is recorded and scripted.
struct Fake {
    log: RefCell<Vec<String>>,
    /// `(probe, message)` refused by the pure-core probe.
    pure_refuses: Option<(&'static str, &'static str)>,
    /// Exports the fake application core lacks.
    missing: Vec<String>,
    /// `(library file, symbol) -> ABI` overrides; everything else is correct.
    abis: BTreeMap<(String, String), u64>,
    run: RunFn,
    ui_refuses: bool,
}
impl Default for Fake {
    fn default() -> Self {
        Self {
            log: RefCell::default(),
            pure_refuses: None,
            missing: Vec::new(),
            abis: BTreeMap::new(),
            run: Box::new(|args, _| {
                Ok(Out {
                    code: 0,
                    stdout: if args.iter().any(|a| a == COMMAND_SESSION_PROBE) {
                        format!("{COMMAND_SESSION_EXPECTED}\n")
                    } else {
                        String::new()
                    },
                    stderr: String::new(),
                })
            }),
            ui_refuses: false,
        }
    }
}
impl Fake {
    fn logged(&self, prefix: &str) -> Vec<String> {
        self.log
            .borrow()
            .iter()
            .filter(|l| l.starts_with(prefix))
            .cloned()
            .collect()
    }
}
impl Host for Fake {
    fn run(&self, args: &[String], _: Option<&Path>, env: Option<&Env>, _: u64) -> R<Out> {
        self.log
            .borrow_mut()
            .push(format!("run {}", args.join(" ")));
        if let Some(core) = env.and_then(|e| e.get("NARWHAL_APPLICATION_CORE")) {
            self.log.borrow_mut().push(format!("session-core {core}"));
        }
        (self.run)(args, env)
    }
    fn pure_probe(&self, name: &str, library: &Path, env: Option<&Env>) -> R<Value> {
        self.log.borrow_mut().push(format!(
            "pure {name} {} {}",
            library.display(),
            env.and_then(|e| e.get("ENV")).map_or("-", String::as_str)
        ));
        if let Some((probe, message)) = self.pure_refuses {
            if probe == name {
                return Err(message.into());
            }
        }
        Ok(if name == "PURE_CORE_PARSE_PROBE" {
            pure_core_parse_identity()
        } else {
            json!({"qualified_separately": true})
        })
    }
    fn abi_probe(&self, specs: &[(String, PathBuf, String, Vec<String>)], _: &Env) -> R<Value> {
        let mut out = Map::new();
        for (name, path, symbol, exports) in specs {
            let file = path.file_name().unwrap().to_string_lossy().into_owned();
            self.log.borrow_mut().push(format!(
                "abi {name} {} {symbol} {}",
                path.display(),
                exports.len()
            ));
            if file == SO {
                if let Some(m) = exports
                    .iter()
                    .chain([symbol])
                    .find(|e| self.missing.contains(e))
                {
                    return Err(format!("undefined symbol: {m}"));
                }
            }
            let abi = self
                .abis
                .get(&(file.clone(), symbol.clone()))
                .copied()
                .unwrap_or_else(|| {
                    NATIVE_LIBRARY_ABIS
                        .iter()
                        .find(|(f, s, _)| *f == file && s == symbol)
                        .map(|(_, _, a)| *a)
                        .or((symbol == "narwhal_save_jobs_abi").then_some(2))
                        .unwrap_or(1)
                });
            out.insert(name.clone(), json!(abi));
        }
        Ok(Value::Object(out))
    }
    fn ui_core_probe(&self, library: &Path, _: Option<&Env>) -> R<Value> {
        self.log
            .borrow_mut()
            .push(format!("ui {}", library.display()));
        if self.ui_refuses {
            return Err("ui-core ABI/State88/transcript/export evidence differs".into());
        }
        Ok(Value::Object(ui_core_identity()))
    }
    fn geometry(&self, request: Value) -> R<Value> {
        self.log.borrow_mut().push(format!(
            "geometry {} {} {} {}",
            request["action"].as_str().unwrap_or(""),
            request["library"].as_str().unwrap_or(""),
            request["python"].as_str().unwrap_or(""),
            request["probe_root"].as_str().unwrap_or("")
        ));
        Ok(json!({"qualified_separately": true}))
    }
    fn pdf(&self, request: Value) -> R<Value> {
        self.log.borrow_mut().push(format!("pdf {request}"));
        Ok(json!({"schema": 1, "renderer": "Poppler"}))
    }
}

// ---------------------------------------------------------------- contracts

#[test]
fn contract_sets_are_exact_and_shared() {
    assert_eq!(
        NATIVE_COMPONENTS,
        [
            "libnarwhal_cdr_core.so",
            "libnarwhal_geometry_core.so",
            "libnarwhal_platform_core.so",
            "libnarwhal_pure_core.so",
            "libnarwhal_selection_core.so",
            "narwhal-converter-supervisor",
            "narwhal-cdr-multiversion",
            "narwhal-document-core",
            "narwhal-welcome",
            "libnarwhal_automation.so",
            "narwhal-automation",
            "libnarwhal_application_core.so",
            "libnarwhal_ui_core.so",
            "narwhal-picture-trace",
            "narwhal-picture-pdf",
            "narwhal-library-core",
        ]
    );
    assert_eq!(
        PACKAGED_ACCELERATORS,
        [
            "libnarwhal_geometry_core.so",
            "libnarwhal_platform_core.so",
            "libnarwhal_pure_core.so",
            "libnarwhal_selection_core.so",
            "libnarwhal_application_core.so",
            "libnarwhal_ui_core.so",
        ]
    );
    let abis: BTreeMap<&str, (&str, u64)> = NATIVE_LIBRARY_ABIS
        .iter()
        .map(|(n, s, a)| (*n, (*s, *a)))
        .collect();
    assert_eq!(abis.len(), 7);
    assert_eq!(abis[SO], ("narwhal_session_abi", 1));
    assert_eq!(
        abis["libnarwhal_automation.so"],
        ("narwhal_workflow_abi", 1)
    );
    assert_eq!(abis["libnarwhal_cdr_core.so"].1, 3);
    assert_eq!(abis["libnarwhal_geometry_core.so"].1, 4);
    for name in [
        "libnarwhal_platform_core.so",
        "libnarwhal_pure_core.so",
        "libnarwhal_selection_core.so",
    ] {
        assert_eq!(abis[name].1, 1);
    }
    assert_eq!(
        OCCT_LIB_RELATIVE,
        "5.2/python/lib/python3.13/site-packages/cadquery_ocp_novtk.libs"
    );
    let required = required_paths();
    for slot in ["runtime/linux-x86_64/bin/", "narwhal3d/native/"] {
        for name in [
            "libnarwhal_geometry_core.so",
            "libnarwhal_platform_core.so",
            SO,
            UI,
        ] {
            assert!(
                required.contains(&*format!("usr/lib/narwhal3d/{slot}{name}")),
                "{slot}{name}"
            );
        }
    }
    // narwhal3d.sh requires launch/check_native.py, so it is packaged and verified.
    assert!(LAUNCH_FILES.contains(&"check_native.py"));
    assert!(required.contains("usr/lib/narwhal3d/launch/check_native.py"));
    for license in [
        "Native-Rust-Dependencies.txt",
        "PictureTrace-Rust-Dependencies.txt",
        "VectorCraft-MIT.txt",
        "VectorCraft-Apache-2.0.txt",
        "VectorCraft-NOTICE.txt",
        "Library-Rust-Dependencies.txt",
    ] {
        assert!(REQUIRED_LICENSE_FILES.contains(&license), "{license}");
    }
    for notice in [
        "application_core-OPENNURBS.txt",
        "Native-Rust-Dependencies.txt",
    ] {
        assert!(REQUIRED_NOTICE_PATHS.contains(&&*format!("usr/lib/narwhal3d/licenses/{notice}")));
    }
    assert_eq!(EXCLUDED_COMPONENTS, ["optional-converters"]);
    assert_eq!(EXACT_SAVE_HELPER_NAME, "brep_writer-linux-x86_64");
    assert!(EXACT_SAVE_HELPER.ends_with(EXACT_SAVE_HELPER_NAME));
    assert_eq!(APPLICATION_CORE_HISTORY_ABI, 1);
    assert_eq!(APPLICATION_CORE_EXPORTS.len(), 47);
    assert_eq!(
        &APPLICATION_CORE_EXPORTS[..4],
        [
            "narwhal_history_abi",
            "narwhal_history_json",
            "narwhal_session_abi",
            "narwhal_session_json"
        ]
    );
    assert_eq!(APPLICATION_CORE_EXPORTS[30], "nc_session_extrude_state");
    assert_eq!(APPLICATION_CORE_EXPORTS[32], "nc_session_loft_state");
    assert_eq!(APPLICATION_CORE_EXPORTS[41], "nc_selection_report");
    assert_eq!(APPLICATION_CORE_EXPORTS[42], "nc_mode_plan");
    assert_eq!(APPLICATION_CORE_EXPORTS[43], "nc_planarsrf_plan");
    assert_eq!(APPLICATION_CORE_EXPORTS[44], "nc_dir_plan");
    assert_eq!(APPLICATION_CORE_EXPORTS[45], "nc_layer_plan");
    assert_eq!(
        APPLICATION_CORE_EXPORTS[46],
        "nc_session_set_curvature_target"
    );
    assert_eq!(PURE_CORE_PROBES.len(), 13);
    assert_eq!(REQUIRED_ARTIFACT_IDS.len(), 6);
    assert_eq!(sorted_patch_inputs().len(), PATCH_INPUTS.len());
}

#[test]
fn self_checks_pass() {
    crate::linux_release::self_check().unwrap();
    crate::linux_assemble::self_check(&RealHost).unwrap();
}

#[test]
fn app_run_and_desktop_carry_one_exact_version() {
    let rendered = render_app_run("0.4.6").unwrap();
    assert_eq!(
        rendered
            .lines()
            .filter(|l| *l == "export NARWHAL3D_VERSION=0.4.6")
            .count(),
        1
    );
    assert!(rendered.contains("${APPIMAGE:-}"));
    assert!(rendered.contains("export NARWHAL3D_PACKAGE_PATH=\"$APPIMAGE\""));
    err(render_app_run("0.4.6;touch-bad"));
    verify_app_run_version(&rendered, "0.4.6").unwrap();
    err(verify_app_run_version(&rendered, "0.4.4"));
    let desktop = render_desktop_entry("0.4.6").unwrap();
    verify_desktop_version(&desktop, "0.4.6").unwrap();
    err(verify_desktop_version(&desktop, "0.4.5"));
    err(verify_desktop_version(
        &format!("{desktop}X-AppImage-Version=0.4.6\n"),
        "0.4.6",
    ));
}

#[test]
fn manifest_paths_must_be_canonical_public_and_inside_the_runtime() {
    for good in [
        "usr/lib/narwhal3d/narwhal3d/cdr_reader.py",
        "usr/lib/narwhal3d/tools/blender-patched/blender",
        EXACT_SAVE_HELPER,
        EXCLUDED_APP_TREE,
    ] {
        checked_relative(good).unwrap();
    }
    for bad in [
        "../escape",
        "/absolute",
        "vendor/private",
        "dir\\child",
        "a/../b",
        "a//b",
        "./a",
        "usr/lib/narwhal3d/tools/other",
        "usr/lib/narwhal3d/narwhal3d/kernel/bin/other",
        EXCLUDED_APP_FILES[0],
    ] {
        err(checked_relative(bad));
    }
    // Every forbidden part (private report trees etc.) is refused inside the payload.
    for part in FORBIDDEN_PARTS {
        err(checked_relative(&format!("usr/lib/narwhal3d/{part}/x")));
    }
    assert!(is_excluded_package_payload("kernel/bin/helper"));
    assert!(!is_excluded_package_payload("kernel/bin"));
    assert!(!is_excluded_package_payload("cdr_reader.py"));
}

#[test]
fn identity_pins_every_release_field() {
    let source_root = Path::new("/nonexistent");
    let expected = Expected {
        version: "0.4.6",
        revision: &"A".repeat(40),
        source_date_epoch: Some(5),
        source_root,
    };
    let hash = "a".repeat(64);
    let identity = json!({"product": PRODUCT, "version": "0.4.6", "platform": PLATFORM,
        "package_format": PACKAGE_FORMAT, "app_root": APP_ROOT_RELATIVE,
        "runtime_flavor": RUNTIME_FLAVOR, "blender_version": BLENDER_VERSION,
        "runtime_source_commit": BLENDER_SOURCE_COMMIT,
        "appimagetool_version": APPIMAGETOOL_VERSION, "appimagetool_sha256": APPIMAGETOOL_SHA256,
        "appimage_runtime_version": APPIMAGE_RUNTIME_VERSION,
        "appimage_runtime_sha256": APPIMAGE_RUNTIME_SHA256,
        "source_revision": "a".repeat(40), "max_host_glibc": "2.35", "source_date_epoch": 5,
        "runtime_build_source_date_epoch": null, "runtime_required_glibc": "2.28",
        "lock_sha256": hash, "runtime_patch_aggregate_sha256": hash,
        "runtime_binary_sha256": hash, "runtime_build_timestamp_utc": "2026-01-01T00:00:00Z"});
    let manifest = |identity: Value| {
        json!({"schema": 1, "identity": identity, "excluded_components": ["optional-converters"]})
            .as_object()
            .unwrap()
            .clone()
    };
    verify_identity(&manifest(identity.clone()), &expected).unwrap();
    for (key, value) in [
        ("version", json!("0.4.7")),
        ("source_revision", json!("b".repeat(40))),
        ("source_date_epoch", json!(6)),
        ("runtime_build_source_date_epoch", json!(-1)),
        ("runtime_build_source_date_epoch", json!(true)),
        ("runtime_required_glibc", json!("2.36")),
        ("runtime_required_glibc", json!("x")),
        ("lock_sha256", json!("A".repeat(64))),
        ("runtime_build_timestamp_utc", json!("2026-01-01")),
        ("appimage_runtime_sha256", json!(hash)),
    ] {
        let mut damaged = identity.clone();
        damaged[key] = value;
        err(verify_identity(&manifest(damaged), &expected));
    }
    let mut missing = identity.clone();
    missing
        .as_object_mut()
        .unwrap()
        .remove("runtime_build_source_date_epoch");
    err(verify_identity(&manifest(missing), &expected));
    let mut altered = manifest(identity);
    altered.insert("excluded_components".into(), json!([]));
    err(verify_identity(&altered, &expected));
}

// ---------------------------------------------------------- native manifest

/// A complete, correct native manifest fixture and its AppDir.
fn native_fixture(root: &Path) -> Value {
    let app = root.join(APP_ROOT_RELATIVE);
    let mut records = json!({"required_glibc": "2.28"});
    for (index, name) in NATIVE_COMPONENTS.iter().enumerate() {
        let path = put(
            &app.join(NATIVE_COMPONENT_RELATIVE).join(name),
            format!("native-{index}-{name}").as_bytes(),
        );
        records[name] = json!({"size": fs::metadata(&path).unwrap().len(),
                               "sha256": sha256_file(&path).unwrap()});
        if PACKAGED_ACCELERATORS.contains(name) {
            put(
                &app.join("narwhal3d/native").join(name),
                &fs::read(&path).unwrap(),
            );
        }
    }
    for (name, _, abi) in NATIVE_LIBRARY_ABIS {
        records[name]["abi"] = json!(abi);
    }
    for (key, value) in pure_core_parse_identity().as_object().unwrap() {
        records["libnarwhal_pure_core.so"][key] = value.clone();
    }
    records[SO]["history_abi"] = json!(1);
    records[SO]["exports"] = json!(APPLICATION_CORE_EXPORTS.to_vec());
    records["narwhal-welcome"]["launch_contract"] = json!(1);
    for (key, value) in ui_core_identity() {
        records[UI][key] = value;
    }
    let observer = put(
        &app.join("narwhal3d/native/document-observer/_narwhal_document_observer.so"),
        b"observer",
    );
    put(
        &observer.with_file_name("libnarwhal_document_observer.so"),
        b"native ABI",
    );
    // A source-free package carries the Python glue and a binary-bound compact proof.
    let mut sources = Map::new();
    for path in crate::windows_assemble::OBSERVER_COMPACT_SOURCES {
        let digest = if path.starts_with("narwhal3d/") {
            sha256_file(&put(&app.join(path), path.as_bytes())).unwrap()
        } else {
            sha(path.as_bytes())
        };
        sources.insert(path.to_string(), json!(digest));
    }
    let compact = json!({"version": 1, "resource_contract": "explicit-opt-in-cooperative-sdk-v1",
        "observer_sha256": sha256_file(&observer).unwrap(),
        "native_abi_sha256": sha(b"native ABI"),
        "core_sha256": sha256_file(&app.join("narwhal3d/native").join(SO)).unwrap(),
        "sources": sources});
    let package = crate::windows_assemble::compact_package_record(&compact).unwrap();
    put(
        &observer.with_file_name("build.json"),
        json!({"compact": compact, "compact_package": package})
            .to_string()
            .as_bytes(),
    );
    records["document-observer"] =
        json!({"sha256": sha256_file(&observer).unwrap(), "qualification": "fixture"});
    records
}

#[test]
fn native_manifest_binds_both_slots_abis_parser_history_and_observer() {
    let dir = scratch();
    let root = &dir.0;
    let records = native_fixture(root);
    let app = root.join(APP_ROOT_RELATIVE);
    verify_native_manifest(root, &records).unwrap();
    let rejects = |damaged: &Value| err(verify_native_manifest(root, damaged));
    for name in NATIVE_COMPONENTS.iter().chain(["document-observer"].iter()) {
        let mut omitted = records.clone();
        omitted.as_object_mut().unwrap().remove(*name);
        rejects(&omitted);
    }
    let mut damaged = records.clone();
    damaged["document-observer"]["sha256"] = json!("0".repeat(64));
    rejects(&damaged);
    // A Linux package without a binary-bound compact proof would refuse to start.
    let receipt = app.join("narwhal3d/native/document-observer/build.json");
    let shipped = fs::read(&receipt).unwrap();
    put(&receipt, b"{}\n");
    assert!(rejects(&records).contains("package-qualified compact"));
    put(&receipt, &shipped);
    verify_native_manifest(root, &records).unwrap();
    for (key, value) in [
        ("abi", json!(2)),
        ("history_abi", json!(2)),
        ("exports", json!(APPLICATION_CORE_EXPORTS[1..].to_vec())),
    ] {
        let mut damaged = records.clone();
        damaged[SO][key] = value;
        rejects(&damaged);
        damaged[SO].as_object_mut().unwrap().remove(key);
        rejects(&damaged);
    }
    for key in ["parse_abi", "parser_exports", "reply_bytes"] {
        let mut damaged = records.clone();
        damaged["libnarwhal_pure_core.so"]
            .as_object_mut()
            .unwrap()
            .remove(key);
        assert!(err(verify_native_manifest(root, &damaged)).contains("parser"));
    }
    let mut damaged = records.clone();
    damaged["narwhal-welcome"]["launch_contract"] = json!(0);
    rejects(&damaged);
    // Each packaged slot: missing, different bytes, or a symlink is refused.
    for name in PACKAGED_ACCELERATORS {
        for slot in [NATIVE_COMPONENT_RELATIVE, "narwhal3d/native"] {
            let path = app.join(slot).join(name);
            let data = fs::read(&path).unwrap();
            for mode in ["missing", "different", "linked"] {
                fs::remove_file(&path).unwrap();
                match mode {
                    "different" => drop(put(&path, b"wrong")),
                    "linked" => symlink(put(&app.join("link-target"), &data), &path).unwrap(),
                    _ => {}
                }
                assert!(
                    verify_native_manifest(root, &records).is_err(),
                    "{mode} {slot}/{name}"
                );
                let _ = fs::remove_file(&path);
                put(&path, &data);
            }
        }
    }
    let observer = app.join("narwhal3d/native/document-observer/_narwhal_document_observer.so");
    fs::remove_file(&observer).unwrap();
    rejects(&records);
    put(&observer, b"observer");
    verify_native_manifest(root, &records).unwrap();
}

#[test]
fn ui_core_manifest_requires_identity_and_current_sources() {
    let dir = scratch();
    let source = &dir.0;
    put(&source.join("native/ui_core/src/lib.rs"), b"fn ui() {}");
    let mut records = json!({UI: Value::Object(ui_core_identity())});
    records[UI]["source_inputs"] = json!(source_inventory(source, "ui_core").unwrap());
    verify_ui_core_manifest(&records, source).unwrap();
    for key in ui_core_identity()
        .keys()
        .chain(["source_inputs".to_string()].iter())
    {
        let mut damaged = records.clone();
        damaged[UI].as_object_mut().unwrap().remove(key);
        err(verify_ui_core_manifest(&damaged, source));
    }
    put(&source.join("native/ui_core/src/lib.rs"), b"changed");
    err(verify_ui_core_manifest(&records, source));
}

#[test]
fn notice_payload_requires_every_license() {
    let mut actual: BTreeMap<String, Value> = REQUIRED_NOTICE_PATHS
        .iter()
        .map(|p| {
            (
                p.to_string(),
                json!({"type": if p.ends_with("/licenses") {"directory"} else {"file"}}),
            )
        })
        .collect();
    verify_notice_payload(&actual).unwrap();
    actual.insert(
        "usr/lib/narwhal3d/licenses/AppImage-MIT.txt".into(),
        json!({"type": "symlink"}),
    );
    err(verify_notice_payload(&actual));
    actual.remove("usr/lib/narwhal3d/licenses/AppImage-MIT.txt");
    err(verify_notice_payload(&actual));
}

#[test]
fn inventory_matches_the_assembler_and_refuses_escaping_links() {
    let dir = scratch();
    let appdir = dir.0.join("AppDir");
    put(&appdir.join("usr/lib/narwhal3d/narwhal3d/a.py"), b"a");
    put(&appdir.join("narwhal3d.png"), b"png");
    symlink("narwhal3d.png", appdir.join(".DirIcon")).unwrap();
    put(&appdir.join(MANIFEST_RELATIVE), b"{}");
    let written = inventory(&appdir).unwrap();
    let actual = actual_inventory(&appdir).unwrap();
    assert_eq!(written, actual.values().cloned().collect::<Vec<_>>());
    assert!(!actual.contains_key(MANIFEST_RELATIVE));
    assert_eq!(actual[".DirIcon"]["target"], json!("narwhal3d.png"));
    assert_eq!(actual["narwhal3d.png"]["sha256"], json!(sha(b"png")));
    validate_appdir_paths(&appdir).unwrap();
    for (name, target) in [
        ("abs", "/etc/passwd"),
        ("escape", "../outside"),
        ("broken", "missing"),
    ] {
        put(&dir.0.join("outside"), b"x");
        let link = appdir.join(name);
        symlink(target, &link).unwrap();
        err(actual_inventory(&appdir));
        err(validate_appdir_paths(&appdir));
        fs::remove_file(link).unwrap();
    }
    symlink(
        "../narwhal3d.png",
        appdir.join("usr/lib/narwhal3d/licenses"),
    )
    .unwrap();
    assert!(err(actual_inventory(&appdir)).contains("licenses"));
}

// ------------------------------------------------------- executed ABI gates

#[test]
fn verifier_executes_every_probe_against_the_adjacent_slots() {
    let fake = Fake::default();
    let app = Path::new("app");
    let env: Env = [("ENV".to_string(), "value".to_string())].into();
    verify_native_library_abis(app, Path::new("python"), &env, &fake).unwrap();
    let pure: Vec<String> = fake.logged("pure ");
    assert_eq!(
        pure,
        PURE_CORE_PROBES
            .iter()
            .map(|p| format!("pure {p} app/narwhal3d/native/libnarwhal_pure_core.so value"))
            .collect::<Vec<_>>()
    );
    let abi = fake.logged("abi ");
    let application: Vec<&String> = abi
        .iter()
        .filter(|l| l.contains(&format!("app/narwhal3d/native/{SO}")))
        .collect();
    assert_eq!(application.len(), 6, "{abi:?}");
    assert!(
        application.iter().all(|l| l.ends_with(" 47")),
        "{application:?}"
    );
    for symbol in [
        "narwhal_history_abi",
        "narwhal_load_jobs_abi",
        "narwhal_save_jobs_abi",
        "narwhal_runtime_hash_abi",
        "narwhal_clipboard_envelope_abi",
    ] {
        assert!(abi.iter().any(|l| l.contains(symbol)), "{symbol}");
    }
    assert!(abi
        .iter()
        .any(|l| l.contains("app/runtime/linux-x86_64/bin/libnarwhal_automation.so")));
    assert_eq!(
        fake.logged("geometry "),
        ["geometry probe app/narwhal3d/native/libnarwhal_geometry_core.so python app"]
    );
    assert_eq!(fake.logged("session-core ").len(), 1);
    assert!(fake.logged("session-core ")[0].ends_with(&format!("narwhal3d/native/{SO}")));
}

#[test]
fn verifier_refuses_wrong_or_missing_executed_abis() {
    let app = Path::new("app");
    let env = Env::new();
    for (file, symbol, abi) in [
        (SO, "narwhal_history_abi", 2),
        (SO, "narwhal_session_abi", 2),
        (SO, "narwhal_runtime_hash_abi", 0),
        (SO, "narwhal_clipboard_envelope_abi", 2),
        (SO, "narwhal_load_jobs_abi", 2),
        (SO, "narwhal_save_jobs_abi", 1),
        (
            "libnarwhal_geometry_core.so",
            "narwhal_geometry_core_abi_version",
            3,
        ),
        ("libnarwhal_cdr_core.so", "narwhal_cdr_abi_version", 2),
    ] {
        let fake = Fake {
            abis: [((file.to_string(), symbol.to_string()), abi)].into(),
            ..Default::default()
        };
        let e = err(verify_native_library_abis(
            app,
            Path::new("python"),
            &env,
            &fake,
        ));
        assert!(e.contains("packaged native accelerator ABIs"), "{e}");
        assert!(fake.logged("geometry ").is_empty());
    }
    for missing in APPLICATION_CORE_EXPORTS {
        let fake = Fake {
            missing: vec![missing.to_string()],
            ..Default::default()
        };
        err(verify_native_library_abis(
            app,
            Path::new("python"),
            &env,
            &fake,
        ));
    }
    let wrong_session = Fake {
        run: Box::new(|_, _| {
            Ok(Out {
                code: 0,
                stdout: "Location of point object:|2|1|(0.0, 0.0, 0.0)".into(),
                stderr: String::new(),
            })
        }),
        ..Default::default()
    };
    assert!(err(verify_native_library_abis(
        app,
        Path::new("python"),
        &env,
        &wrong_session
    ))
    .contains("command-session admission differs"));
}

#[test]
fn pure_core_refusals_stop_both_entrypoints_before_abi_probes() {
    for probe in PURE_CORE_PROBES {
        let message = "required STL/helper semantics refused";
        let fake = Fake {
            pure_refuses: Some((probe, message)),
            ..Default::default()
        };
        let e = err(verify_native_library_abis(
            Path::new("app"),
            Path::new("python"),
            &Env::new(),
            &fake,
        ));
        assert!(e.contains(message), "{e}");
        assert!(fake.logged("abi ").is_empty(), "{probe}");
        let fake = Fake {
            pure_refuses: Some((probe, "parser refused")),
            ..Default::default()
        };
        let mut records = Map::new();
        records.insert("libnarwhal_pure_core.so".into(), json!({}));
        assert!(
            err(pure_core_records(Path::new("native"), &mut records, &fake))
                .contains("parser refused")
        );
    }
    let fake = Fake::default();
    let mut records = Map::new();
    records.insert("libnarwhal_pure_core.so".into(), json!({"size": 1}));
    pure_core_records(Path::new("native"), &mut records, &fake).unwrap();
    assert_eq!(fake.logged("pure ").len(), PURE_CORE_PROBES.len());
    for (key, value) in pure_core_parse_identity().as_object().unwrap() {
        assert_eq!(&records["libnarwhal_pure_core.so"][key], value);
    }
}

#[test]
fn assembler_records_executed_abis_history_and_exports() {
    let dir = scratch();
    let (native, occt) = (dir.0.join("native"), dir.0.join("occt"));
    fs::create_dir_all(&occt).unwrap();
    let fresh = || -> Map<String, Value> {
        NATIVE_COMPONENTS
            .iter()
            .map(|n| (n.to_string(), json!({})))
            .collect()
    };
    let fake = Fake::default();
    let mut records = fresh();
    native_abi_records(&native, &occt, &mut records, &fake).unwrap();
    assert_eq!(
        records[SO],
        json!({"abi": 1, "history_abi": 1, "runtime_hash_abi": 1, "clipboard_envelope_abi": 1,
               "exports": APPLICATION_CORE_EXPORTS.to_vec()})
    );
    let history = fake
        .logged("abi ")
        .into_iter()
        .find(|l| l.contains("narwhal_history_abi"))
        .unwrap();
    assert!(
        history.ends_with(" 47"),
        "history probe must demand every export: {history}"
    );
    for (file, symbol, abi) in [
        (SO, "narwhal_history_abi", 2),
        (SO, "narwhal_session_abi", 2),
        (SO, "narwhal_runtime_hash_abi", 2),
        (SO, "narwhal_clipboard_envelope_abi", 2),
        (SO, "narwhal_save_jobs_abi", 1),
        (
            "libnarwhal_selection_core.so",
            "narwhal_selection_core_abi_version",
            2,
        ),
    ] {
        let fake = Fake {
            abis: [((file.to_string(), symbol.to_string()), abi)].into(),
            ..Default::default()
        };
        err(native_abi_records(&native, &occt, &mut fresh(), &fake));
    }
    for missing in ["narwhal_history_json", "nc_selection_report"] {
        let fake = Fake {
            missing: vec![missing.into()],
            ..Default::default()
        };
        err(native_abi_records(&native, &occt, &mut fresh(), &fake));
    }
    // One probe: exact value admitted, a wrong value refused, the symbol is requested.
    let fake = Fake::default();
    assert_eq!(
        probe_native_library_abi(
            &native.join(SO),
            "narwhal_session_abi",
            1,
            &occt,
            &[],
            &fake
        )
        .unwrap(),
        1
    );
    assert!(fake.logged("abi ")[0].contains("narwhal_session_abi"));
    let wrong = Fake {
        abis: [((SO.to_string(), "narwhal_session_abi".to_string()), 2)].into(),
        ..Default::default()
    };
    err(probe_native_library_abi(
        &native.join(SO),
        "narwhal_session_abi",
        1,
        &occt,
        &[],
        &wrong,
    ));
    err(probe_native_library_abi(
        &native.join(SO),
        "narwhal_session_abi",
        1,
        &dir.0.join("no-occt"),
        &[],
        &fake,
    ));
}

#[test]
fn abi_child_loads_real_libraries_and_requires_exports() {
    // The test binary itself is not a shared library; use libc, which every host has.
    let libc = ["/lib64/libc.so.6", "/lib/x86_64-linux-gnu/libc.so.6"]
        .into_iter()
        .find(|p| Path::new(p).is_file());
    let Some(libc) = libc else { return };
    err(abi_probe_child(
        &json!({"specs": [["c", libc, "narwhal_session_abi", []]]}),
    ));
    err(abi_probe_child(
        &json!({"specs": [["c", "/nonexistent.so", "getpid", []]]}),
    ));
    let missing =
        abi_probe_child(&json!({"specs": [["c", libc, "getpid", ["narwhal_missing_export"]]]}));
    assert!(err(missing).contains("narwhal_missing_export"));
}

#[test]
fn command_session_and_supervisor_probes_execute_real_children() {
    let dir = scratch();
    let host = RealHost;
    let python = |out: &str, code: i32| {
        script(
            &dir.0.join(format!("python-{code}-{}", out.len())),
            &format!("printf '%s\\n' '{out}'\nexit {code}\n"),
        )
    };
    probe_command_session(
        Path::new("core.so"),
        &dir.0,
        &python(COMMAND_SESSION_EXPECTED, 0),
        &Env::new(),
        &host,
    )
    .unwrap();
    assert!(err(probe_command_session(
        Path::new("core.so"),
        &dir.0,
        &python("other", 0),
        &Env::new(),
        &host
    ))
    .contains("command-session admission differs"));
    assert!(err(probe_command_session(
        Path::new("core.so"),
        &dir.0,
        &python(COMMAND_SESSION_EXPECTED, 1),
        &Env::new(),
        &host
    ))
    .contains("command-session admission failed"));
    let good = r#"{"returncode":0,"stdout":"","stderr":"","timed_out":false,"error":null}"#;
    let supervisor = |name: &str, body: &str| script(&dir.0.join(name), body);
    probe_supervisor_memory(
        &supervisor("ok", &format!("case \" $* \" in *\" --memory-mib 64 \"*) printf '%s\\n' '{good}';; *) exit 2;; esac\n")),
        &host,
    )
    .unwrap();
    for (name, body) in [
        ("no-limit", "exit 2\n".to_string()),
        (
            "timed",
            format!(
                "printf '%s\\n' '{}'\n",
                good.replace("\"timed_out\":false", "\"timed_out\":true")
            ),
        ),
        (
            "error",
            format!(
                "printf '%s\\n' '{}'\n",
                good.replace("\"error\":null", "\"error\":\"x\"")
            ),
        ),
        ("text", "echo not-json\n".to_string()),
    ] {
        err(probe_supervisor_memory(&supervisor(name, &body), &host));
    }
}

#[test]
fn picture_tracer_must_actually_trace() {
    let dir = scratch();
    let png = disc_png(48, 16.0);
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n") && png.len() > 60);
    let host = RealHost;
    let tracer = |name: &str, body: &str| {
        script(
            &dir.0.join(name),
            &format!("test -s \"$1\" || exit 3\nprintf '%s' '{body}'\n"),
        )
    };
    let good = tracer("good", r#"{"loops":[{"closed":true,"nodes":[1,2,3,4]}]}"#);
    assert_eq!(
        probe_picture_trace(&good, &host).unwrap(),
        json!({"loops": 1, "nodes": 4})
    );
    for (i, body) in [
        r#"{"loops":[]}"#,
        r#"{"loops":[{"closed":false,"nodes":[1,2,3,4]}]}"#,
        r#"{"loops":[{"closed":true,"nodes":[1,2,3]}]}"#,
        r#"{"loops":[{"closed":true,"nodes":[1,2,3,4]},{"closed":true,"nodes":[1,2,3,4]}]}"#,
        "not json",
    ]
    .iter()
    .enumerate()
    {
        err(probe_picture_trace(
            &tracer(&format!("bad{i}"), body),
            &host,
        ));
    }
}

#[test]
fn appimage_compression_keeps_explicit_cpu_and_memory_bounds() {
    let command = appimagetool_command(
        Path::new("tool"),
        Path::new("runtime"),
        Path::new("appdir"),
        Path::new("appimage"),
    );
    assert_eq!(
        command[1..4],
        ["--appimage-extract-and-run", "--runtime-file", "runtime"]
    );
    for flag in [
        "--mksquashfs-opt=-processors",
        "--mksquashfs-opt=4",
        "--mksquashfs-opt=-mem",
        "--mksquashfs-opt=512M",
    ] {
        assert!(command.contains(&flag.to_string()), "{flag}");
    }
}

// ------------------------------------------- packaged runtime exports and ABI

/// One dynamic symbol: name, info (binding << 4 | type), visibility, section index.
type Symbol<'a> = (&'a str, u8, u8, u16);
const GLOBAL_FUNCTION: u8 = 0x12;

/// A minimal x86-64 ELF file: header, names, symbols, then the section table, written from
/// the ELF-64 layout without the reader under test.
fn elf_with(symbols: &[Symbol<'_>]) -> Vec<u8> {
    let mut names = vec![0_u8];
    let mut table = vec![0_u8; 24];
    for (name, info, visibility, section) in symbols {
        table.extend_from_slice(&(names.len() as u32).to_le_bytes());
        table.extend_from_slice(&[*info, *visibility]);
        table.extend_from_slice(&section.to_le_bytes());
        table.extend_from_slice(&[0; 16]);
        names.extend_from_slice(name.as_bytes());
        names.push(0);
    }
    let names_at = 64_u64;
    let table_at = names_at + names.len() as u64;
    let sections_at = table_at + table.len() as u64;
    let mut file = b"\x7fELF\x02\x01\x01".to_vec();
    file.resize(16, 0);
    file.extend_from_slice(&3_u16.to_le_bytes()); // position-independent executable
    file.extend_from_slice(&62_u16.to_le_bytes()); // x86-64
    file.resize(40, 0);
    file.extend_from_slice(&sections_at.to_le_bytes());
    file.resize(58, 0);
    file.extend_from_slice(&64_u16.to_le_bytes());
    file.extend_from_slice(&3_u16.to_le_bytes());
    file.resize(64, 0);
    file.extend_from_slice(&names);
    file.extend_from_slice(&table);
    file.resize(file.len() + 64, 0); // the null section
    for (kind, at, len, link) in [
        (11_u32, table_at, table.len() as u64, 2_u32),
        (3, names_at, names.len() as u64, 0),
    ] {
        let mut section = vec![0_u8; 64];
        section[4..8].copy_from_slice(&kind.to_le_bytes());
        section[24..32].copy_from_slice(&at.to_le_bytes());
        section[32..40].copy_from_slice(&len.to_le_bytes());
        section[40..44].copy_from_slice(&link.to_le_bytes());
        file.extend_from_slice(&section);
    }
    file
}

#[test]
fn only_defined_visible_functions_count_as_exports() {
    let dir = scratch();
    let file = elf_with(&[
        ("global", GLOBAL_FUNCTION, 0, 1),
        ("weak", 0x22, 0, 1),
        ("protected", GLOBAL_FUNCTION, 3, 1),
        ("imported", GLOBAL_FUNCTION, 0, 0),
        ("local", 0x02, 0, 1),
        ("data", 0x11, 0, 1),
        ("hidden", GLOBAL_FUNCTION, 2, 1),
    ]);
    let read = |bytes: &[u8]| exported_functions(&put(&dir.0.join("elf"), bytes));
    let found: Vec<String> = read(&file).unwrap().into_iter().collect();
    assert_eq!(found, ["global", "protected", "weak"]);
    for (what, offset, value) in [
        ("magic", 0, 0_u8),
        ("32-bit", 4, 1),
        ("big-endian", 5, 2),
        ("object file", 16, 1),
        ("other machine", 18, 183),
        ("no sections", 60, 0),
        ("table past the end", 47, 255),
    ] {
        let mut bad = file.clone();
        bad[offset] = value;
        assert!(read(&bad).is_err(), "{what}");
    }
    for len in 0..file.len() {
        assert!(read(&file[..len]).is_err(), "cut at {len}");
    }
    // A file this test did not write: the C library exports `getpid`.
    // /proc is Linux-only; the ELF fixture checks above stand on every platform.
    #[cfg(target_os = "linux")]
    {
        let maps = fs::read_to_string("/proc/self/maps").unwrap();
        let libc = maps
            .lines()
            .filter_map(|line| line.split_whitespace().nth(5))
            .find(|path| path.contains("/libc.so") || path.contains("/libc-"))
            .expect("libc is mapped");
        let exports = exported_functions(Path::new(libc)).unwrap();
        assert!(exports.contains("getpid") && exports.contains("malloc"));
    }
}

/// Just enough of an AppDir to reach the packaged runtime's own checks.
fn runtime_probe_appdir(dir: &Path, symbols: &[Symbol<'_>]) {
    let app = dir.join(APP_ROOT_RELATIVE);
    let runtime = app.join(RUNTIME_RELATIVE);
    let native = app.join(NATIVE_COMPONENT_RELATIVE);
    put(&native.join("libnarwhal_cdr_core.so"), b"library");
    for name in ["geometry", "platform", "pure", "selection"] {
        put(
            &adjacent(&app, &format!("libnarwhal_{name}_core.so")),
            b"library",
        );
    }
    for path in [
        app.join("narwhal3d.sh"),
        runtime.join("blender"),
        runtime.join("5.2/python/bin/python3.13"),
        native.join("narwhal-converter-supervisor"),
        native.join("narwhal-cdr-multiversion"),
        native.join("narwhal-document-core"),
        native.join("narwhal-welcome"),
    ] {
        let data = match path.file_name().unwrap().to_str().unwrap() {
            "blender" => elf_with(symbols),
            "narwhal-welcome" => WELCOME_MARKERS.concat(),
            _ => b"program".to_vec(),
        };
        put(&path, &data);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::create_dir_all(runtime.join(OCCT_LIB_RELATIVE)).unwrap();
    put(
        &runtime.join(".narwhal3d-native-runtime.json"),
        br#"{"version_first_line": "Narwhal 3D 5.2.2"}"#,
    );
}

/// Answers the supervisor, the version banner and, with `probe`, the host-core question.
fn runtime_probe_host(probe: &'static str) -> Fake {
    Fake {
        run: Box::new(move |args, env| {
            let stdout = if args.iter().any(|a| a == "--memory-mib") {
                r#"{"returncode": 0, "timed_out": false, "error": null}"#.to_owned()
            } else if args.iter().any(|a| a == "--python-expr") {
                let env = env.expect("a clean environment");
                assert_eq!(env["PYTHONDONTWRITEBYTECODE"], "1");
                assert!(env["LD_LIBRARY_PATH"].ends_with(OCCT_LIB_RELATIVE));
                format!("Narwhal 3D 5.2.2\n\n{probe}\nBlender quit\n")
            } else if args.iter().any(|a| a == COMMAND_SESSION_PROBE) {
                format!("{COMMAND_SESSION_EXPECTED}\n")
            } else if args[0].ends_with("/blender") {
                "Narwhal 3D 5.2.2\n".to_owned()
            } else {
                String::new()
            };
            Ok(Out {
                code: 0,
                stdout,
                stderr: String::new(),
            })
        }),
        ..Default::default()
    }
}

fn runtime_symbols(missing: &str) -> Vec<Symbol<'static>> {
    // A missing name stays in the file as an import: a text search would accept it.
    REQUIRED_RUNTIME_EXPORTS
        .iter()
        .map(|name| (*name, GLOBAL_FUNCTION, 0, u16::from(*name != missing)))
        .collect()
}

#[test]
fn release_verification_refuses_a_runtime_without_a_required_export() {
    for missing in REQUIRED_RUNTIME_EXPORTS {
        let dir = scratch();
        runtime_probe_appdir(&dir.0, &runtime_symbols(missing));
        let fake = runtime_probe_host("NARWHAL_HOST_CORE_ABI 1 2");
        assert_eq!(
            err(verify_executables_and_imports(&dir.0, &fake)),
            format!("packaged runtime does not export {missing}")
        );
        assert!(fake.logged("run ").is_empty(), "nothing was executed");
    }
}

#[test]
fn release_verification_refuses_a_runtime_of_another_host_core_abi() {
    let dir = scratch();
    runtime_probe_appdir(&dir.0, &runtime_symbols(""));
    for bad in [
        "",
        "NARWHAL_HOST_CORE_ABI 2 1", // the runtime has the next ABI version
        "NARWHAL_HOST_CORE_ABI 2 2",
        "NARWHAL_HOST_CORE_ABI 1",
        "NARWHAL_HOST_CORE_ABI 1 2\nNARWHAL_HOST_CORE_ABI 1 2",
    ] {
        let e = err(verify_executables_and_imports(
            &dir.0,
            &runtime_probe_host(bad),
        ));
        assert!(
            e.contains("host-core ABI 1") && e.contains("nh_scene_publish_mesh"),
            "{bad:?}: {e}"
        );
    }
    // The right answer gets past the runtime, to the native host (A2), and with a
    // linked host bundle in place, to the next (unanswered) component.
    let e = err(verify_executables_and_imports(
        &dir.0,
        &runtime_probe_host("NARWHAL_HOST_CORE_ABI 1 2"),
    ));
    assert!(
        e.contains("packaged native host") && e.contains("bin/narwhal-host"),
        "{e}"
    );
    put_native_host(&dir.0.join(APP_ROOT_RELATIVE));
    let e = err(verify_executables_and_imports(
        &dir.0,
        &runtime_probe_host("NARWHAL_HOST_CORE_ABI 1 2"),
    ));
    assert!(e.contains("multi-version CDR reader"), "{e}");
}

#[test]
fn repo_runtime_contract_matches_the_patch_and_the_header() {
    let patch = fs::read_to_string(repo_root().join("blender_patches/apply_host_core.rs")).unwrap();
    let cmake = patch.split("\"#;").next().unwrap();
    let mut exports: Vec<&str> = cmake
        .split("LINKER:--export-dynamic-symbol=")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .collect();
    let service = patch
        .split_once("const SERVICE_EXPORTS: [&str; ")
        .and_then(|(_, rest)| rest.split_once("] = ["))
        .and_then(|(_, rest)| rest.split_once("];"))
        .expect("SERVICE_EXPORTS")
        .0;
    exports.extend(service.split('"').skip(1).step_by(2));
    exports.sort_unstable();
    assert_eq!(exports, REQUIRED_RUNTIME_EXPORTS);

    let header =
        fs::read_to_string(repo_root().join("native/host_core/include/host_core.h")).unwrap();
    for line in [
        format!("#define NH_ABI_VERSION {HOST_CORE_ABI}u"),
        format!("#define NH_MALFORMED {HOST_CORE_MALFORMED}"),
        format!("#define NH_VERSION_MISMATCH {HOST_CORE_VERSION_MISMATCH}"),
    ] {
        assert!(header.lines().any(|l| l.trim() == line), "{line}");
    }
}

/// `NARWHAL_RUNTIME_TREE=<built Linux runtime> cargo test -- --ignored repo_built_runtime`.
#[test]
#[ignore = "needs NARWHAL_RUNTIME_TREE, a built Linux runtime"]
fn repo_built_runtime_exports_and_reports_this_host_core_abi() {
    let tree = PathBuf::from(std::env::var_os("NARWHAL_RUNTIME_TREE").unwrap());
    let blender = tree.join("blender");
    verify_runtime_exports(&blender).unwrap();
    let libraries = [tree.join("lib"), tree.join(OCCT_LIB_RELATIVE)]
        .map(|p| p.to_string_lossy().into_owned())
        .join(":");
    probe_host_core_abi(&blender, &libraries, &RealHost).unwrap();
}

// --------------------------------------------------------- runtime markers

/// A self-consistent native runtime, lock and identity (no real ELF needed:
/// `readelf` is answered by the host).
fn runtime_fixture(appdir: &Path) -> (Map<String, Value>, Value, PathBuf) {
    let lock = json!({"schema": 1, "product": PRODUCT, "platform": PLATFORM,
        "runtime": development_runtime(),
        "artifacts": [
            {"id": "appimagetool", "version": APPIMAGETOOL_VERSION,
             "filename": "appimagetool-x86_64.AppImage", "sha256": APPIMAGETOOL_SHA256,
             "executable": true},
            {"id": "appimage-runtime", "kind": "appimage-runtime",
             "version": APPIMAGE_RUNTIME_VERSION, "filename": "runtime-x86_64",
             "sha256": APPIMAGE_RUNTIME_SHA256},
            {"id": "blender-runtime"}, {"id": "rhino3dm"}, {"id": "cadquery-ocp-novtk"},
            {"id": "cadquery-ocp-proxy"}]});
    let lock_bytes = serde_json::to_vec(&lock).unwrap();
    put(&appdir.join(LOCK_RELATIVE), &lock_bytes);
    let runtime = appdir.join(APP_ROOT_RELATIVE).join(RUNTIME_RELATIVE);
    let mut binary = b"\x7fELF".to_vec();
    for m in RUNTIME_MARKERS {
        binary.extend_from_slice(m);
        binary.push(0);
    }
    let blender = put(&runtime.join("blender"), &binary);
    let records: Vec<(String, String)> = sorted_patch_inputs()
        .into_iter()
        .map(|n| (n.to_string(), sha(n.as_bytes())))
        .collect();
    let marker = json!({"schema": 1, "product": PRODUCT, "platform": PLATFORM,
        "runtime_flavor": RUNTIME_FLAVOR, "blender_version": BLENDER_VERSION,
        "blender_source_commit": BLENDER_SOURCE_COMMIT, "build_source_date_epoch": 1700000000,
        "build_timestamp_utc": "2023-11-14T22:13:20Z",
        "version_first_line": "Narwhal 3D 5.2.2 (hash d13f752e)",
        "patch_inputs": records.iter().map(|(p, s)| json!({"path": p, "sha256": s})).collect::<Vec<_>>(),
        "patch_aggregate_sha256": patch_aggregate(&records),
        "binary_sha256": sha(&binary)});
    put(
        &runtime.join(".narwhal3d-native-runtime.json"),
        marker.to_string().as_bytes(),
    );
    let identity = json!({"lock_sha256": sha(&lock_bytes), "runtime_required_glibc": "2.35",
        "runtime_build_source_date_epoch": 1700000000,
        "runtime_build_timestamp_utc": "2023-11-14T22:13:20Z",
        "runtime_patch_aggregate_sha256": marker["patch_aggregate_sha256"],
        "runtime_binary_sha256": marker["binary_sha256"]});
    (identity.as_object().unwrap().clone(), marker, blender)
}
fn readelf_host(version: &'static str) -> Fake {
    Fake {
        run: Box::new(move |_, _| {
            Ok(Out {
                code: 0,
                stdout: format!("  0x0010:   Name: GLIBC_2.2.5  Flags: none\n  Name: {version}\n"),
                stderr: String::new(),
            })
        }),
        ..Default::default()
    }
}

#[test]
fn runtime_markers_require_every_native_patch_and_input() {
    if on_path_for_test("readelf").is_none() {
        return;
    }
    let dir = scratch();
    let appdir = dir.0.join("AppDir");
    let (mut identity, mut marker, blender) = runtime_fixture(&appdir);
    let runtime = blender.parent().unwrap().to_path_buf();
    let host = readelf_host("GLIBC_2.35");
    verify_lock_and_markers(&appdir, &identity, &host).unwrap();
    assert!(err(verify_lock_and_markers(
        &appdir,
        &identity,
        &readelf_host("GLIBC_2.34")
    ))
    .contains("GLIBC"));
    assert!(err(verify_lock_and_markers(
        &appdir,
        &identity,
        &readelf_host("GLIBC_2.36")
    ))
    .contains("capped"));
    let original = fs::read(&blender).unwrap();
    let write_marker = |marker: &Value| {
        put(
            &runtime.join(".narwhal3d-native-runtime.json"),
            marker.to_string().as_bytes(),
        );
    };
    for (index, message) in [
        (0, "host-core pilot marker"),
        (1, "native startup hook marker"),
        (2, "native painter marker"),
        (3, "title/quit markers"),
        (4, "title/quit markers"),
    ] {
        let needle = RUNTIME_MARKERS[index];
        let replaced: Vec<u8> = {
            let text = String::from_utf8_lossy(&original).replace(
                std::str::from_utf8(needle).unwrap(),
                &"#".repeat(needle.len()),
            );
            text.into_bytes()
        };
        put(&blender, &replaced);
        marker["binary_sha256"] = json!(sha(&replaced));
        identity.insert(
            "runtime_binary_sha256".into(),
            marker["binary_sha256"].clone(),
        );
        write_marker(&marker);
        let e = err(verify_lock_and_markers(&appdir, &identity, &host));
        assert!(e.contains(message), "{e}");
    }
    put(&blender, &original);
    marker["binary_sha256"] = json!(sha(&original));
    identity.insert(
        "runtime_binary_sha256".into(),
        marker["binary_sha256"].clone(),
    );
    let complete = marker["patch_inputs"].clone();
    for omitted in [
        "blender_patches/apply_statusbar_height.rs",
        "blender_patches/apply_window_overlay.rs",
        "blender_patches/narwhal3d_window_icons.json",
        "native/host_core/src/scene.rs",
        "blender_patches/native_painter/bpy_narwhal_painter.cc",
    ] {
        let kept: Vec<Value> = complete
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["path"] != json!(omitted))
            .cloned()
            .collect();
        let pairs: Vec<(String, String)> = kept
            .iter()
            .map(|i| {
                (
                    i["path"].as_str().unwrap().into(),
                    i["sha256"].as_str().unwrap().into(),
                )
            })
            .collect();
        marker["patch_inputs"] = json!(kept);
        marker["patch_aggregate_sha256"] = json!(patch_aggregate(&pairs));
        identity.insert(
            "runtime_patch_aggregate_sha256".into(),
            marker["patch_aggregate_sha256"].clone(),
        );
        write_marker(&marker);
        assert!(
            err(verify_lock_and_markers(&appdir, &identity, &host)).contains("patch input list"),
            "{omitted}"
        );
    }
    marker["patch_inputs"] = complete;
    let pairs: Vec<(String, String)> = sorted_patch_inputs()
        .into_iter()
        .map(|n| (n.to_string(), sha(n.as_bytes())))
        .collect();
    marker["patch_aggregate_sha256"] = json!(patch_aggregate(&pairs));
    identity.insert(
        "runtime_patch_aggregate_sha256".into(),
        marker["patch_aggregate_sha256"].clone(),
    );
    write_marker(&marker);
    verify_lock_and_markers(&appdir, &identity, &host).unwrap();
    put(&runtime.join(".narwhal3d-artifact.json"), b"{}");
    assert!(err(verify_lock_and_markers(&appdir, &identity, &host)).contains("official"));
}
fn on_path_for_test(program: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|d| d.join(program))
            .find(|p| p.is_file())
    })
}

#[test]
fn assembler_patch_provenance_matches_the_verifier_aggregate() {
    let dir = scratch();
    for name in PATCH_INPUTS {
        put(&dir.0.join(name), name.as_bytes());
    }
    let (records, aggregate) = expected_patch_provenance(&dir.0).unwrap();
    let pairs: Vec<(String, String)> = records
        .iter()
        .map(|r| {
            (
                r["path"].as_str().unwrap().into(),
                r["sha256"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert_eq!(
        pairs.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(),
        sorted_patch_inputs()
    );
    assert_eq!(aggregate, patch_aggregate(&pairs));
    fs::remove_file(dir.0.join(PATCH_INPUTS[3])).unwrap();
    err(expected_patch_provenance(&dir.0));
}

// --------------------------------------------------------- staging/assembly

#[test]
fn staging_copies_both_slots_licenses_pdf_and_exact_save_helper() {
    let dir = scratch();
    let root = &dir.0;
    let (app, source, runtime, native, exact, pdf) = (
        root.join("app"),
        root.join("source"),
        root.join("runtime"),
        root.join("native"),
        root.join("exact-save"),
        root.join("pdf-renderer"),
    );
    fs::create_dir_all(app.join("licenses")).unwrap();
    put(
        &source.join("native/application_core/OPENNURBS_LICENSE"),
        b"maintained license",
    );
    put(&runtime.join("blender"), b"runtime");
    for name in NATIVE_COMPONENTS {
        put(&native.join(name), name.as_bytes());
    }
    put(&exact.join(EXACT_SAVE_HELPER_NAME), b"helper");
    put(&exact.join(EXACT_SAVE_LICENSE_NAME), b"opennurbs license");
    let pdf_record = json!({"schema": 1, "renderer": "Poppler"});
    let fake = Fake::default();
    let inputs = StageInputs {
        source_root: &source,
        app_root: &app,
        runtime_dir: &runtime,
        native_dir: &native,
        exact_save_dir: &exact,
        pdf_dir: &pdf,
        observed: false,
    };
    let record = json!({"sha256": sha(b"helper")});
    assert_eq!(
        stage_native_payload(&inputs, &pdf_record, &record, &fake).unwrap(),
        None
    );
    let pdf_calls = fake.logged("pdf ");
    assert_eq!(pdf_calls.len(), 1);
    let call: Value = serde_json::from_str(&pdf_calls[0][4..]).unwrap();
    assert_eq!(call["action"], json!("stage"));
    assert_eq!(
        call["destination"],
        json!(app.join(NATIVE_COMPONENT_RELATIVE).to_string_lossy())
    );
    assert_eq!(fs::read(app.join(EXACT_SAVE_RELATIVE)).unwrap(), b"helper");
    assert_eq!(
        fs::read(app.join("licenses").join(EXACT_SAVE_LICENSE_NAME)).unwrap(),
        b"opennurbs license"
    );
    assert_eq!(
        fs::read(app.join("licenses/application_core-OPENNURBS.txt")).unwrap(),
        b"maintained license"
    );
    assert_eq!(
        fs::read(app.join(RUNTIME_RELATIVE).join("blender")).unwrap(),
        b"runtime"
    );
    for name in NATIVE_COMPONENTS {
        assert_eq!(
            fs::read(app.join(NATIVE_COMPONENT_RELATIVE).join(name)).unwrap(),
            name.as_bytes()
        );
    }
    for name in PACKAGED_ACCELERATORS {
        assert_eq!(
            fs::read(app.join("narwhal3d/native").join(name)).unwrap(),
            name.as_bytes(),
            "{name}"
        );
    }
    // A changed helper or a changed PDF bundle is refused.
    let again = root.join("again");
    fs::create_dir_all(again.join("licenses")).unwrap();
    let wrong = json!({"sha256": sha(b"other")});
    err(stage_native_payload(
        &StageInputs {
            app_root: &again,
            ..inputs
        },
        &pdf_record,
        &wrong,
        &fake,
    ));
    let again = root.join("again2");
    fs::create_dir_all(again.join("licenses")).unwrap();
    err(stage_native_payload(
        &StageInputs {
            app_root: &again,
            ..inputs
        },
        &json!({}),
        &record,
        &fake,
    ));
}

#[test]
fn snapshot_sdk_is_refused_before_any_side_effect() {
    struct Forbidden;
    impl Host for Forbidden {
        fn run(&self, _: &[String], _: Option<&Path>, _: Option<&Env>, _: u64) -> R<Out> {
            panic!("release guard bypassed")
        }
    }
    let dir = scratch();
    let args = AssembleArgs {
        version: "0.4.12".into(),
        source_revision: "a".repeat(40),
        source_date_epoch: 1,
        source_root: dir.0.clone(),
        sdk_source: "snapshot".into(),
        sdk_build: dir.0.join("sdk"),
        runtime_dir: dir.0.join("runtime"),
        native_components_dir: dir.0.join("native"),
        native_host_bundle: dir.0.join("host"),
        pdf_renderer_dir: dir.0.join("pdf"),
        document_core_artifacts: dir.0.join("doc"),
        exact_save_helper_dir: dir.0.join("exact"),
        runtime_libs_dir: dir.0.join("libs"),
        appimagetool: dir.0.join("tool"),
        appimage_runtime: dir.0.join("rt"),
        output_dir: dir.0.join("out"),
    };
    assert!(err(assemble(&args, &Forbidden)).contains("snapshot SDK is not release-qualified"));
    assert!(!dir.0.join("out").exists());
    for (version, revision) in [
        ("0.5.0", "a".repeat(40)),
        ("0.4.1", "a".repeat(39)),
        ("../x", "a".repeat(40)),
    ] {
        let bad = AssembleArgs {
            version: version.into(),
            source_revision: revision,
            sdk_source: "stock".into(),
            ..args.clone_paths()
        };
        err(assemble(&bad, &Forbidden));
    }
    let parsed = parse_assemble(&["--version".into(), "0.4.1".into()]);
    assert!(err(parsed).contains("required arguments missing"));
}
impl AssembleArgs {
    fn clone_paths(&self) -> AssembleArgs {
        AssembleArgs {
            version: self.version.clone(),
            source_revision: self.source_revision.clone(),
            source_date_epoch: self.source_date_epoch,
            source_root: self.source_root.clone(),
            sdk_source: self.sdk_source.clone(),
            sdk_build: self.sdk_build.clone(),
            runtime_dir: self.runtime_dir.clone(),
            native_components_dir: self.native_components_dir.clone(),
            native_host_bundle: self.native_host_bundle.clone(),
            pdf_renderer_dir: self.pdf_renderer_dir.clone(),
            document_core_artifacts: self.document_core_artifacts.clone(),
            exact_save_helper_dir: self.exact_save_helper_dir.clone(),
            runtime_libs_dir: self.runtime_libs_dir.clone(),
            appimagetool: self.appimagetool.clone(),
            appimage_runtime: self.appimage_runtime.clone(),
            output_dir: self.output_dir.clone(),
        }
    }
}

#[test]
fn source_package_and_license_tree_refuse_private_or_linked_payload() {
    let dir = scratch();
    let package = dir.0.join("narwhal3d");
    put(&package.join("cdr_reader.py"), b"public");
    fs::create_dir_all(package.join("kernel/bin")).unwrap();
    validate_release_source_package(&package).unwrap();
    put(&package.join("kernel/bin/helper"), b"x");
    err(validate_release_source_package(&package));
    fs::remove_file(package.join("kernel/bin/helper")).unwrap();
    put(&package.join(EXCLUDED_PACKAGE_FILES[0]), b"x");
    err(validate_release_source_package(&package));
    fs::remove_file(package.join(EXCLUDED_PACKAGE_FILES[0])).unwrap();
    put(&package.join("artifacts/x"), b"x");
    err(validate_release_source_package(&package));
    fs::remove_dir_all(package.join("artifacts")).unwrap();
    symlink("/etc", package.join("escape")).unwrap();
    err(validate_release_source_package(&package));
    fs::remove_file(package.join("escape")).unwrap();
    symlink("cdr_reader.py", package.join("alias.py")).unwrap();
    validate_release_source_package(&package).unwrap();
    err(validate_source_tree(&package, "licenses", true));
    // copytree keeps links, skips bytecode, keeps directory modes.
    put(&package.join("__pycache__/x.pyc"), b"x");
    put(&package.join("y.pyc"), b"x");
    fs::set_permissions(package.join("kernel"), fs::Permissions::from_mode(0o750)).unwrap();
    copy_tree(&package, &dir.0.join("copy"), true).unwrap();
    assert!(dir.0.join("copy/alias.py").is_symlink());
    assert!(!dir.0.join("copy/__pycache__").exists() && !dir.0.join("copy/y.pyc").exists());
    assert_eq!(
        fs::metadata(dir.0.join("copy/kernel"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o750
    );
}

#[test]
fn appimage_checksum_and_name_are_exact() {
    let dir = scratch();
    let image = put(&dir.0.join("Narwhal_3D-0.4.6-x86_64.AppImage"), b"image");
    let sidecar = dir.0.join("Narwhal_3D-0.4.6-x86_64.AppImage.sha256");
    put(
        &sidecar,
        format!("{}  Narwhal_3D-0.4.6-x86_64.AppImage\n", sha(b"image")).as_bytes(),
    );
    verify_appimage_checksum(&image).unwrap();
    for text in [
        format!("{}  other.AppImage\n", sha(b"image")),
        format!("{}  Narwhal_3D-0.4.6-x86_64.AppImage\n", sha(b"other")),
        "x Narwhal_3D-0.4.6-x86_64.AppImage\n".to_string(),
    ] {
        put(&sidecar, text.as_bytes());
        err(verify_appimage_checksum(&image));
    }
    let expected = Expected {
        version: "0.4.7",
        revision: "",
        source_date_epoch: None,
        source_root: &dir.0,
    };
    assert!(err(verify_release(&image, &expected, &Fake::default()))
        .contains("unexpected AppImage filename"));
}

// ------------------------------------------------------------ observer pair

fn observer_fixture(root: &Path) -> (PathBuf, PathBuf, Value) {
    let source = root.join("source");
    for path in crate::windows_assemble::OBSERVER_COMPACT_SOURCES {
        put(&source.join(path), path.as_bytes());
    }
    put(&source.join("native/application_core/src/lib.rs"), b"core");
    put(
        &source.join("native/command_core/src/lib.rs"),
        b"mod engine; // was: mod gone;\n",
    );
    put(&source.join("native/command_core/src/engine.rs"), b"engine");
    put(
        &source.join("native/pure_core/src/lib.rs"),
        b"pub(crate) mod nested;\n",
    );
    put(
        &source.join("native/pure_core/src/nested/mod.rs"),
        b"#[cfg(test)]\n#[path = \"deep.rs\"]\nmod deep;\n",
    );
    put(&source.join("native/pure_core/src/nested/deep.rs"), b"deep");
    // An untracked stray file that no module declares is not compiled.
    put(&source.join("native/pure_core/src/stray.rs"), b"stray");
    let native = root.join("native");
    let library = put(
        &native.join("document-observer/_narwhal_document_observer.so"),
        b"observer",
    );
    let native_abi = put(
        &library.with_file_name("libnarwhal_document_observer.so"),
        b"native ABI",
    );
    let core = put(&native.join(SO), b"core library");
    let digest = |p: &Path| sha256_file(p).unwrap();
    let host = "d5fed4447838a0645bfc82cf6ccc684e1c6ca6d4568533e044adf9754de169d4";
    let native_sources: Map<String, Value> = crate::windows_assemble::OBSERVER_ABI_SOURCES
        .iter()
        .map(|p| (p.to_string(), json!(digest(&source.join(p)))))
        .collect();
    let record = json!({"upstream_sdist_sha256": OBSERVER_SDIST, "native_sources": native_sources,
        "source_sha256": digest(&source.join("native/document_observer/observer.cpp")),
        "host": {"sha256": host, "version": "3.13", "cache_tag": "cpython-313", "soabi": "x", "extension": "/private"},
        "entries": [{"label": "control", "status": "GREEN", "sha256": digest(&library), "native_abi_sha256": digest(&native_abi), "log": "/private"}],
        "integration": {"loader": {"status": "GREEN"}, "registry": {"status": "GREEN"},
            "adapter_sha256": digest(&source.join("narwhal3d/native_object_registry.py")),
            "loader_sha256": digest(&source.join("narwhal3d/native_document_observer.py")),
            "core_sha256": digest(&core)}});
    (source, native, record)
}

#[test]
fn linux_observer_admits_only_exact_lifetime_and_compact_proofs() {
    let dir = scratch();
    let (source, native, mut record) = observer_fixture(&dir.0);
    let receipt = native.join("document-observer/build.json");
    let write = |record: &Value| put(&receipt, record.to_string().as_bytes());
    write(&record);
    validate_observer(&source, &native, PLATFORM, None, None).unwrap();
    let library_sha = sha(b"observer");
    let checks: Map<String, Value> = crate::windows_assemble::OBSERVER_LIFETIME_CHECKS
        .iter()
        .map(|(k, v)| (k.to_string(), json!(v)))
        .collect();
    let lifetime = json!({"abi": 1, "platform": PLATFORM, "library_sha256": library_sha, "native_abi_sha256": sha(b"native ABI"),
        "host_sha256": record["host"]["sha256"], "source_sha256": record["source_sha256"],
        "loader_sha256": record["integration"]["loader_sha256"], "checks": checks,
        "evidence": "/private/log"});
    record["master_lifetime"] = lifetime.clone();
    write(&record);
    validate_observer(&source, &native, PLATFORM, None, None).unwrap();
    for (key, value) in [
        ("abi", json!(2)),
        ("platform", json!("windows-x86_64")),
        ("library_sha256", json!("0")),
    ] {
        let mut damaged = record.clone();
        damaged["master_lifetime"][key] = value;
        write(&damaged);
        assert!(
            err(validate_observer(&source, &native, PLATFORM, None, None))
                .contains("master lifetime")
        );
    }
    let mut damaged = record.clone();
    damaged["master_lifetime"]["checks"]["mutation-copy"] = json!("GREEN");
    write(&damaged);
    err(validate_observer(&source, &native, PLATFORM, None, None));
    let mut sources = Map::new();
    let mut paths: Vec<String> = crate::windows_assemble::OBSERVER_COMPACT_SOURCES
        .iter()
        .map(|s| s.to_string())
        .collect();
    paths.extend(
        [
            "native/application_core/src/lib.rs",
            "native/command_core/src/lib.rs",
            "native/command_core/src/engine.rs",
            "native/pure_core/src/lib.rs",
            "native/pure_core/src/nested/mod.rs",
            "native/pure_core/src/nested/deep.rs",
        ]
        .map(String::from),
    );
    for path in paths {
        sources.insert(
            path.clone(),
            json!(sha256_file(&source.join(&path)).unwrap()),
        );
    }
    record["compact"] = json!({"version": 1, "resource_contract": "explicit-opt-in-cooperative-sdk-v1",
        "observer_sha256": library_sha, "native_abi_sha256": sha(b"native ABI"), "core_sha256": sha(b"core library"), "sources": sources});
    write(&record);
    validate_observer(&source, &native, PLATFORM, None, None).unwrap();
    put(
        &source.join("native/pure_core/src/nested/deep.rs"),
        b"changed",
    );
    assert!(err(validate_observer(&source, &native, PLATFORM, None, None)).contains("compact"));
    put(&source.join("native/pure_core/src/nested/deep.rs"), b"deep");
    // A stray file never changes the closure; editing it is still admitted.
    put(
        &source.join("native/pure_core/src/stray.rs"),
        b"edited stray",
    );
    put(
        &source.join("native/command_core/src/other.rs"),
        b"another stray",
    );
    validate_observer(&source, &native, PLATFORM, None, None).unwrap();
    // Declaring it edits a compiled (hashed) file and is refused.
    put(
        &source.join("native/command_core/src/lib.rs"),
        b"mod engine;\nmod other;\n",
    );
    assert!(err(validate_observer(&source, &native, PLATFORM, None, None)).contains("compact"));
    put(
        &source.join("native/command_core/src/lib.rs"),
        b"mod engine; // was: mod gone;\n",
    );
    validate_observer(&source, &native, PLATFORM, None, None).unwrap();
    let mut extra = record.clone();
    extra["compact"]["sources"]["unreviewed.rs"] = json!("0");
    write(&extra);
    err(validate_observer(&source, &native, PLATFORM, None, None));
    write(&record);
    // Staging keeps the relocation-safe proofs and drops private paths.
    let app = dir.0.join("app");
    let staged = stage_observer(&source, &native, &app, PLATFORM, None, None).unwrap();
    assert_eq!(staged["sha256"], json!(library_sha));
    let packaged: Value = serde_json::from_slice(
        &fs::read(app.join("narwhal3d/native/document-observer/build.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(packaged["compact"], record["compact"]);
    assert!(packaged["master_lifetime"].get("evidence").is_none());
    assert_eq!(packaged["master_lifetime"]["checks"], lifetime["checks"]);
    assert!(
        packaged["host"].get("extension").is_none() && packaged["entries"][0].get("log").is_none()
    );
}

/// Stage a compact-qualified pair into a source-free application root.
fn packaged_compact(root: &Path) -> (PathBuf, PathBuf, Value) {
    let (source, native, mut record) = observer_fixture(root);
    let mut sources = Map::new();
    let mut paths: Vec<String> = crate::windows_assemble::OBSERVER_COMPACT_SOURCES
        .iter()
        .map(|s| s.to_string())
        .collect();
    paths.extend(
        [
            "native/application_core/src/lib.rs",
            "native/command_core/src/lib.rs",
            "native/command_core/src/engine.rs",
            "native/pure_core/src/lib.rs",
            "native/pure_core/src/nested/mod.rs",
            "native/pure_core/src/nested/deep.rs",
        ]
        .map(String::from),
    );
    for path in paths {
        sources.insert(
            path.clone(),
            json!(sha256_file(&source.join(&path)).unwrap()),
        );
    }
    record["compact"] = json!({"version": 1, "resource_contract": "explicit-opt-in-cooperative-sdk-v1",
        "observer_sha256": sha(b"observer"), "native_abi_sha256": sha(b"native ABI"), "core_sha256": sha(b"core library"), "sources": sources});
    put(
        &native.join("document-observer/build.json"),
        record.to_string().as_bytes(),
    );
    let app = root.join("app");
    // The package carries the Python glue and the core, never native/ sources.
    for path in crate::windows_assemble::OBSERVER_COMPACT_SOURCES {
        if path.starts_with("narwhal3d/") {
            put(&app.join(path), path.as_bytes());
        }
    }
    let core = put(&app.join("narwhal3d/native").join(SO), b"core library");
    stage_observer(&source, &native, &app, PLATFORM, None, None).unwrap();
    assert!(!app.join("native").exists());
    let receipt: Value = serde_json::from_slice(
        &fs::read(app.join("narwhal3d/native/document-observer/build.json")).unwrap(),
    )
    .unwrap();
    (app, core, receipt)
}

#[test]
fn repo_compact_closure_is_the_declared_module_tree_of_this_checkout() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = root.canonicalize().unwrap();
    let closure = crate::windows_assemble::compact_closure(&root).unwrap();
    let tracked = std::process::Command::new("git")
        .args([
            "-C",
            &root.to_string_lossy(),
            "ls-files",
            "--",
            "native/application_core/src/*.rs",
            "native/command_core/src/*.rs",
            "native/pure_core/src/*.rs",
        ])
        .output()
        .unwrap();
    let mut expected: Vec<String> = crate::windows_assemble::OBSERVER_COMPACT_SOURCES
        .iter()
        .map(|s| s.to_string())
        .chain(
            String::from_utf8(tracked.stdout)
                .unwrap()
                .lines()
                .map(String::from),
        )
        .collect();
    let mut got = closure.clone();
    expected.sort();
    got.sort();
    assert!(got.len() > 150, "{}", got.len());
    assert_eq!(
        got, expected,
        "every tracked core source is a declared module"
    );
}

#[test]
fn packaged_compact_proof_binds_shipped_binaries_without_sources() {
    use crate::windows_assemble::verify_compact_package;
    let dir = scratch();
    let (app, core, receipt) = packaged_compact(&dir.0);
    verify_compact_package(&app, &core).unwrap();
    let observer = app.join("narwhal3d/native/document-observer/_narwhal_document_observer.so");
    let shipped = app.join("narwhal3d/native/document-observer/build.json");
    let native_abi = app.join("narwhal3d/native/document-observer/libnarwhal_document_observer.so");
    let refused = |what: &str| {
        let message = err(verify_compact_package(&app, &core));
        assert!(
            message.contains("package-qualified compact"),
            "{what}: {message}"
        );
    };
    // One changed byte in either shipped binary.
    for binary in [&observer, &native_abi, &core] {
        let original = fs::read(binary).unwrap();
        let mut changed = original.clone();
        changed[0] ^= 1;
        fs::write(binary, &changed).unwrap();
        refused("binary byte");
        fs::write(binary, &original).unwrap();
    }
    // A shipped glue input differs from the qualified source.
    let glue = app.join("narwhal3d/model.py");
    fs::write(&glue, b"edited").unwrap();
    refused("shipped glue");
    fs::write(&glue, b"narwhal3d/model.py").unwrap();
    verify_compact_package(&app, &core).unwrap();
    // Missing package proof (a source-only receipt) and missing compact proof.
    for key in ["compact_package", "compact"] {
        let mut stripped = receipt.clone();
        stripped.as_object_mut().unwrap().remove(key);
        put(&shipped, stripped.to_string().as_bytes());
        refused(key);
    }
    // A proof from another build: other binaries, or other sources.
    let mut other = receipt.clone();
    other["compact_package"]["core_sha256"] = json!(sha(b"another build core"));
    put(&shipped, other.to_string().as_bytes());
    refused("other build binaries");
    let mut other = receipt.clone();
    other["compact"]["observer_sha256"] = json!(sha(b"another build observer"));
    put(&shipped, other.to_string().as_bytes());
    refused("other build source proof");
    let mut other = receipt.clone();
    other["compact"]["sources"]["native/pure_core/src/nested/deep.rs"] = json!(sha(b"other"));
    put(&shipped, other.to_string().as_bytes());
    refused("other build sources");
    let mut other = receipt.clone();
    other["compact"]["sources"]
        .as_object_mut()
        .unwrap()
        .remove("native/application_core/Cargo.lock");
    other["compact_package"] =
        crate::windows_assemble::compact_package_record(&other["compact"]).unwrap();
    put(&shipped, other.to_string().as_bytes());
    refused("incomplete source map");
    let mut other = receipt.clone();
    other["compact_package"]["note"] = json!("extra");
    put(&shipped, other.to_string().as_bytes());
    refused("extra package field");
    put(&shipped, receipt.to_string().as_bytes());
    verify_compact_package(&app, &core).unwrap();
}

// ------------------------------------------------------------ ui-core probe

/// A minimal correct ui-core model with one injectable fault.
#[derive(Default)]
struct FakeUi {
    missing: Option<String>,
    abi: Option<(&'static str, u32)>,
    capabilities: Option<u64>,
    fault: &'static str,
    state: RefCell<(u64, u64, u64, u64)>, // owners, snapshots, rows, bytes
}
impl UiLib for FakeUi {
    fn has(&self, name: &str) -> bool {
        self.missing.as_deref() != Some(name)
    }
    fn abi(&self, name: &str) -> R<u32> {
        Ok(match self.abi {
            Some((n, v)) if n == name => v,
            _ => 1,
        })
    }
    fn capabilities(&self) -> R<u64> {
        Ok(self.capabilities.unwrap_or(7))
    }
    fn editor_edit(&self, _: u64, text: &[u32], state: &mut EditorState) -> R<u32> {
        if self.fault == "edit" {
            return Ok(1);
        }
        *state = EditorState {
            handle: 9,
            revision: 1,
            text_revision: 1,
            length: text.len() as u64,
            ..Default::default()
        };
        if self.fault == "length" {
            state.length = 2;
        }
        Ok(0)
    }
    fn editor_read(&self, _: u64, _: u64, output: &mut [u32]) -> R<u32> {
        output[0] = if self.fault == "read" { 66 } else { 65 };
        Ok(0)
    }
    fn editor_close(&self, _: u64) -> R<u32> {
        Ok((self.fault == "editor-close") as u32)
    }
    fn transcript_apply(
        &self,
        handle: u64,
        request: &TranscriptRequest,
        request_size: usize,
        data: &[u8],
        reply: &mut TranscriptReply,
        reply_size: usize,
    ) -> R<u32> {
        if (request_size != 40 || reply_size != 56) && self.fault != "sizes" {
            return Ok(1);
        }
        let mut s = self.state.borrow_mut();
        *reply = match request.op {
            0 => {
                s.0 += 1;
                TranscriptReply {
                    handle: 5,
                    revision: 1,
                    ..Default::default()
                }
            }
            1 => {
                s.2 = 5;
                TranscriptReply {
                    handle,
                    revision: 2,
                    len: if self.fault == "append" { 1 } else { 2 },
                    ..Default::default()
                }
            }
            4 => {
                s.1 += 1;
                s.3 = transcript_payload().len() as u64;
                TranscriptReply {
                    handle,
                    revision: 2,
                    len: 2,
                    token: 3,
                    count: 2,
                    bytes: s.3,
                    kind: 1,
                }
            }
            _ => return Ok(1),
        };
        let _ = data;
        Ok(0)
    }
    fn transcript_read(
        &self,
        _: u64,
        _: u64,
        _: u64,
        output: &mut [u8],
        needed: &mut usize,
    ) -> R<u32> {
        let mut payload = transcript_payload();
        if self.fault == "bytes" {
            payload[8] = 0;
        }
        output.copy_from_slice(&payload);
        *needed = payload.len();
        Ok(0)
    }
    fn transcript_release(&self, _: u64, _: u64) -> R<u32> {
        let mut s = self.state.borrow_mut();
        s.1 -= 1;
        s.3 = 0;
        Ok((self.fault == "release") as u32)
    }
    fn transcript_close(&self, _: u64) -> R<u32> {
        if self.fault != "leak" {
            *self.state.borrow_mut() = (0, 0, 0, 0);
        }
        Ok((self.fault == "close") as u32)
    }
    fn transcript_stats(&self, stats: &mut [u64; 4]) -> R<u32> {
        let s = *self.state.borrow();
        *stats = [s.0, s.1, s.2, s.3];
        Ok(0)
    }
    fn content_read(
        &self,
        op: u32,
        _: &[u8],
        output: Option<&mut [u8]>,
        needed: &mut usize,
    ) -> R<u32> {
        if op != 4 {
            return Ok((self.fault != "unknown-op") as u32);
        }
        let expected = br#"{"t":"tuple","v":[]}"#;
        *needed = expected.len() + (self.fault == "sizing") as usize;
        if let Some(output) = output {
            output.copy_from_slice(expected);
            if self.fault == "projection" {
                output[0] = b'[';
            }
        }
        Ok(0)
    }
}

#[test]
fn ui_core_probe_executes_every_contract() {
    let identity = probe_library(&FakeUi::default()).unwrap();
    assert_eq!(identity, ui_core_identity());
    admit_identity(&Value::Object(identity)).unwrap();
    for name in ui_core_exports() {
        let fake = FakeUi {
            missing: Some(name.clone()),
            ..Default::default()
        };
        assert!(err(probe_library(&fake)).contains(&name));
    }
    let mut abis = vec![
        "narwhal_editor_abi",
        "narwhal_popup_abi",
        "narwhal_transcript_abi",
        "narwhal_ui_content_abi",
        "narwhal_ui_selection_gesture_abi",
    ];
    abis.extend(PANEL_ABIS.iter().map(|(s, _)| *s));
    for symbol in abis {
        for value in [0, 2] {
            let fake = FakeUi {
                abi: Some((symbol, value)),
                ..Default::default()
            };
            assert!(
                err(probe_library(&fake)).contains("ABI mismatch"),
                "{symbol}"
            );
        }
    }
    err(probe_library(&FakeUi {
        capabilities: Some(3),
        ..Default::default()
    }));
    for fault in [
        "edit",
        "length",
        "read",
        "editor-close",
        "sizes",
        "append",
        "bytes",
        "release",
        "close",
        "leak",
        "sizing",
        "projection",
        "unknown-op",
    ] {
        let e = err(probe_library(&FakeUi {
            fault,
            ..Default::default()
        }));
        assert!(e.starts_with("ui-core"), "{fault}: {e}");
    }
    let mut stale = ui_core_identity();
    stale.insert("state_bytes".into(), json!(80));
    err(admit_identity(&Value::Object(stale)));
    let mut fewer = ui_core_identity();
    fewer.insert("exports".into(), json!(ui_core_exports()[1..].to_vec()));
    err(admit_identity(&Value::Object(fewer)));
}

#[test]
fn ui_core_records_bind_source_and_executed_identity() {
    // The assembler requires the source receipt and the executed identity.
    let fake = Fake {
        ui_refuses: true,
        ..Default::default()
    };
    assert!(fake.ui_core_probe(Path::new(UI), None).is_err());
    let dir = scratch();
    let source = &dir.0;
    put(&source.join("native/ui_core/src/lib.rs"), b"ui");
    err(verify_ui_core_source(&dir.0, source, UI));
}

// ---------------------------------------------------- repository contracts

#[test]
fn repo_launcher_exports_native_boundaries_and_confines_occt() {
    let root = repo_root();
    let path = root.join("narwhal3d.sh");
    let launcher = fs::read_to_string(&path).unwrap();
    assert!(std::process::Command::new("bash")
        .arg("-n")
        .arg(&path)
        .status()
        .unwrap()
        .success());
    // The welcome entry's launch mode exports every native library it resolves.
    let launch = fs::read_to_string(root.join("native/welcome/src/launch.rs")).unwrap();
    for name in [
        "NARWHAL_PURE_CORE",
        "NARWHAL_SELECTION_CORE",
        "NARWHAL_CDR_CORE",
        "NARWHAL_GEOMETRY_CORE",
        "NARWHAL_PLATFORM_CORE",
    ] {
        assert!(launch.contains(&format!("\"{name}\",")), "{name}");
    }
    for needle in [
        // Library names, the runtime choice, the replacing OCCT library path, the
        // test report and desktop integration are behaviour-tested in the welcome
        // crate (native_paths, launch_env, launch) and end to end below; the
        // launcher must hand the whole launch to it.
        "exec \"$WELCOME\" --launch --root \"$ROOT\"",
        "--entry \"$WELCOME\" -- \"$@\"",
        "narwhal-welcome",
        "\"$ROOT\"/runtime/*/bin/narwhal-welcome",
        // Cross-built entries for other machines are skipped: only a runnable one answers.
        "\"$candidate\" --probe",
    ] {
        assert!(launcher.contains(needle), "{needle}");
    }
    assert!(!launcher.contains("${LD_LIBRARY_PATH"));
}

/// Honor launcher precedence, but never accept an adjacent stale build.
fn resolution_matches(
    root: &Path,
    reported: &BTreeMap<String, String>,
    targets: &[(&str, PathBuf)],
) -> bool {
    targets.iter().all(|(name, target)| {
        let file = target.file_name().unwrap();
        let selected = [
            root.join("narwhal3d/native").join(file),
            root.join("runtime/linux-x86_64/bin").join(file),
            target.clone(),
        ]
        .into_iter()
        .find(|p| p.is_file());
        let Some(selected) = selected else {
            return false;
        };
        reported
            .get(*name)
            .and_then(|r| Path::new(r).canonicalize().ok())
            == selected.canonicalize().ok()
            && fs::read(&selected).ok() == fs::read(target).ok()
    })
}

#[test]
fn repo_source_launch_resolves_current_native_cores() {
    let dir = scratch();
    let fixture = &dir.0;
    let target = put(
        &fixture.join("native/pure_core/target/release/libnarwhal_pure_core.so"),
        b"current qualified build",
    );
    let adjacent = put(
        &fixture.join("narwhal3d/native/libnarwhal_pure_core.so"),
        b"current qualified build",
    );
    let runtime = put(
        &fixture.join("runtime/linux-x86_64/bin/libnarwhal_pure_core.so"),
        b"current qualified build",
    );
    let targets = [("NARWHAL_PURE_CORE", target.clone())];
    let matches = |p: &Path| {
        resolution_matches(
            fixture,
            &[(
                "NARWHAL_PURE_CORE".to_string(),
                p.to_string_lossy().into_owned(),
            )]
            .into(),
            &targets,
        )
    };
    assert!(matches(&adjacent) && !matches(&target));
    put(&adjacent, b"stale build");
    assert!(!matches(&adjacent));
    fs::remove_file(&adjacent).unwrap();
    assert!(matches(&runtime));
    put(&runtime, b"stale runtime build");
    assert!(!matches(&runtime));
    fs::remove_file(&runtime).unwrap();
    assert!(matches(&target));
    assert!(!resolution_matches(fixture, &BTreeMap::new(), &targets));
    let root = repo_root();
    let sources = [
        ("NARWHAL_PURE_CORE", root.join("native/pure_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_pure_core.so")),
        ("NARWHAL_SELECTION_CORE", root.join("native/selection_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_selection_core.so")),
        ("NARWHAL_GEOMETRY_CORE", root.join("native/geometry_core/target/release/libnarwhal_geometry_core.so")),
        ("NARWHAL_PLATFORM_CORE", root.join("native/platform_core/target/release/libnarwhal_platform_core.so")),
    ];
    let welcome = root.join("artifacts/welcome/linux-x86_64/narwhal-welcome");
    if !sources.iter().all(|(_, p)| p.is_file()) || !welcome.is_file() {
        return; // source artifacts are not built in this checkout
    }
    let mut command = std::process::Command::new(root.join("narwhal3d.sh"));
    command
        .current_dir(&root)
        .env("NARWHAL3D_LAUNCHER_TEST", "native-paths");
    for (name, _) in &sources {
        command.env_remove(name);
    }
    command.env_remove("NARWHAL_UI_CORE_LIBRARY");
    let output = command.output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let reported: BTreeMap<String, String> = text
        .lines()
        .filter(|l| l.starts_with("NARWHAL_"))
        .filter_map(|l| {
            l.split_once('=')
                .map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .collect();
    assert!(
        output.status.success() && resolution_matches(&root, &reported, &sources),
        "{text}"
    );
    // GUI suites rebuild their environment from this report; without the UI core path the
    // patched runtime never attaches ui_core and paints no command bar (R4 region source).
    let ui_core = root.join("narwhal3d/native/libnarwhal_ui_core.so");
    if ui_core.is_file() {
        assert_eq!(
            reported.get("NARWHAL_UI_CORE_LIBRARY").map(PathBuf::from),
            Some(ui_core),
            "{text}"
        );
    }
}

#[test]
fn repo_package_completeness_and_builder_component_set() {
    let root = repo_root();
    for (source, names) in [
        ("native_document.py", &["narwhal-document-core"][..]),
        (
            "native_document_session.py",
            &["narwhal_application_core", "narwhal_session_abi"],
        ),
        ("native_cdr.py", &["narwhal_cdr_core"]),
        ("native_geometry.py", &["narwhal_geometry_core"]),
        ("native_platform.py", &["narwhal_platform_core"]),
        ("native_pure.py", &["narwhal_pure_core"]),
        ("native_selection.py", &["narwhal_selection_core"]),
        ("embedded_cdr.py", &["narwhal-cdr-multiversion"]),
        ("converter_process.py", &["narwhal-converter-supervisor"]),
        (
            "ai_assistant.py",
            &["libnarwhal_automation.so", "narwhal_automation.dll"],
        ),
        (
            "native_library.py",
            &[
                "narwhal-library-core",
                "narwhal-library-core.exe",
                "runtime",
            ],
        ),
        (
            "trace_picture.py",
            &[
                "narwhal-picture-trace",
                "narwhal-picture-trace.exe",
                "runtime",
            ],
        ),
    ] {
        let text = fs::read_to_string(root.join("narwhal3d").join(source)).unwrap();
        assert!(names.iter().all(|n| text.contains(n)), "{source}");
    }
    let windows = fs::read_to_string(root.join("packaging/windows/narwhal3d_launcher.c")).unwrap();
    assert!(
        windows.contains("narwhal-welcome.exe") && windows.contains("launch_program = welcome")
    );
    // A3: the launcher starts the native host through the welcome, never Blender.
    assert!(
        windows.contains("narwhal-host.exe")
            && windows.contains("L\"--native-host\"")
            && !windows.contains("blender.exe")
            && !windows.contains("bootstrap.py")
    );
    // Every component the Linux builder produces is packaged, and nothing else.
    let builder = fs::read_to_string(root.join("scripts/build_linux_native.py")).unwrap();
    let start = builder.find("COMPONENTS = {").unwrap();
    let block = &builder[start..start + builder[start..].find("\n}\n").unwrap()];
    let built: BTreeSet<&str> = Regex::new(r#"\(([^)]*)\)"#)
        .unwrap()
        .captures_iter(block)
        .flat_map(|c| {
            c.get(1)
                .unwrap()
                .as_str()
                .split(',')
                .map(|s| s.trim().trim_matches('"'))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(
        built,
        NATIVE_COMPONENTS.into_iter().collect::<BTreeSet<_>>()
    );
}

#[test]
fn repo_no_generated_native_binaries_are_committed() {
    let output = std::process::Command::new("git")
        .args([
            "--no-pager",
            "ls-files",
            "*.so",
            "*.dylib",
            "*.dll",
            "*.exe",
            "*.a",
        ])
        .current_dir(repo_root())
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "");
}

#[test]
fn repo_geometry_manifest_requires_current_sources_and_join_semantics() {
    let root = repo_root();
    let metadata = geometry_artifact_receipt::dispatch(&json!({"action": "metadata"})).unwrap();
    let inputs = geometry_artifact_receipt::dispatch(
        &json!({"action": "inventory", "geometry_root": root.to_string_lossy()}),
    )
    .unwrap();
    let cap = json!({"suite": "exact Cap startup", "exact_faces": 3, "closed": true,
        "recipe_verified": true, "supervised": true, "shifted_cone": true});
    let join = json!({"suite": "exact Join startup", "exact_faces": 3, "closed": true,
        "operand_count": 3, "recipe_verified": true});
    let probe = json!({"abi": 4, "capabilities": 8191, "exports": metadata["exports"],
        "join_semantics": join, "cap_semantics": cap});
    let record = json!({"source_inputs": inputs, "geometry_core": probe});
    let check = |record: &Value| {
        verify_geometry_core_manifest(
            &json!({"libnarwhal_geometry_core.so": record}),
            &root,
            &RealHost,
        )
    };
    check(&record).unwrap();
    for key in ["source_inputs", "geometry_core"] {
        let mut damaged = record.clone();
        damaged.as_object_mut().unwrap().remove(key);
        err(check(&damaged));
    }
    for (path, value) in [
        (
            &["geometry_core", "cap_semantics", "shifted_cone"][..],
            json!(false),
        ),
        (&["geometry_core", "capabilities"], json!(511)),
        (
            &["geometry_core", "join_semantics", "operand_count"],
            json!(2),
        ),
    ] {
        let mut damaged = record.clone();
        let mut slot = &mut damaged;
        for key in path {
            slot = &mut slot[*key];
        }
        *slot = value;
        err(check(&damaged));
    }
}

#[test]
fn repo_built_picture_tracer_traces_the_probe_disc() {
    let tracer = repo_root().join("native/picture_trace/target/release/narwhal-picture-trace");
    if !tracer.is_file() {
        return; // not built in this checkout; the fake-tracer contract still runs
    }
    let traced = probe_picture_trace(&tracer, &RealHost).unwrap();
    assert_eq!(traced["loops"], json!(1));
    assert!(traced["nodes"].as_u64().unwrap() >= 4);
}

#[test]
fn release_requires_the_native_host_payload() {
    let required = required_paths();
    for path in crate::linux_native_host::REQUIRED {
        assert!(required.contains(path), "{path}");
        assert!(path.starts_with(&format!(
            "{APP_ROOT_RELATIVE}/{}/",
            crate::linux_native_host::HOST_ROOT_RELATIVE
        )));
    }
    // The welcome supervisor's packaged lookup (launch.rs native_host) is this directory.
    assert_eq!(
        format!("{}/bin", crate::linux_native_host::HOST_ROOT_RELATIVE),
        NATIVE_COMPONENT_RELATIVE
    );
    let args: Vec<String> = ["--version", "0.4.1"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert!(err(parse_assemble(&args)).contains("--native-host-bundle"));
}

/// A minimal linked native host bundle merged into `app_root` (A2).
fn put_native_host(app_root: &Path) {
    use crate::bundle_deps::tests::fake_elf;
    use crate::linux_native_host as h;
    let root = app_root.join(h::HOST_ROOT_RELATIVE);
    let host = root.join(h::HOST);
    put(&host, &{
        let mut bytes = fake_elf(
            &["libnarwhal_geometry_core.so", "libTKernel.so"],
            Some(h::HOST_RUNPATH),
            None,
        );
        bytes.extend_from_slice(crate::windows_release::HOST_BUILD_FEATURES_MARKER);
        bytes
    });
    fs::set_permissions(&host, fs::Permissions::from_mode(0o755)).unwrap();
    put(
        &root.join(h::GEOMETRY),
        &fake_elf(&["libTKernel.so"], Some(h::GEOMETRY_RUNPATH), None),
    );
    put(
        &root.join("lib/occt/libTKernel.so"),
        &fake_elf(&[], Some(h::OCCT_RUNPATH), None),
    );
}
