//! Python retirement ledger: the committed ledger passes against this tree, and every
//! rule goes RED on a mutant (retired symbol reintroduced, entry dropped, evidence or
//! issue removed, uncovered adapter fallback).
use narwhal_source_tools::python_retirement::{
    defines, evaluate, fallback_markers, parse_ledger, read_tree, DEAD_CODE, LEDGER,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

fn root() -> PathBuf {
    if let Some(p) = std::env::var_os("NARWHAL_SOURCE_TEST_ROOT") {
        return p.into();
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

/// The real tree, with optional per-file overrides (`None` deletes a file).
fn tree(overlay: BTreeMap<String, Option<String>>) -> impl Fn(&str) -> Option<String> {
    let base = root();
    move |p: &str| {
        if let Some(v) = overlay.get(p) {
            return v.clone();
        }
        read_tree(&base, p)
    }
}

fn adapters() -> Vec<String> {
    narwhal_source_tools::python_retirement::adapter_paths(&root()).unwrap()
}

fn ledger() -> Value {
    parse_ledger(LEDGER).unwrap()
}

/// Python source that defines every symbol of `entry` (`Class.method` as a method).
fn host_source(entry: &Value) -> String {
    let mut out = String::new();
    for symbol in entry["symbols"].as_array().unwrap() {
        match symbol.as_str().unwrap().split_once('.') {
            Some((class, method)) => {
                out += &format!("class {class}:\n    def {method}(self):\n        pass\n\n")
            }
            None => out += &format!("def {}():\n    pass\n\n", symbol.as_str().unwrap()),
        }
    }
    out
}

/// The first `twin` entry; once the ledger has none (gate 51 deleted the last twins with the
/// Blender host), a retired non-inline entry is turned into one. Its Python file is used when
/// it still exists; once every retired file is deleted (the MCP launcher was the last), the
/// returned overlay recreates it defining exactly the entry's symbols, so the twin rules stay
/// exercised against a file.
fn twin_fixture(ledger: &mut Value) -> (usize, BTreeMap<String, Option<String>>) {
    let entries = ledger["entries"].as_array_mut().unwrap();
    if let Some(i) = entries.iter().position(|e| e["status"] == "twin") {
        return (i, BTreeMap::new());
    }
    let retired = |e: &Value| e["status"] == "retired" && e.get("inline").is_none();
    let mut overlay = BTreeMap::new();
    let i = match entries
        .iter()
        .position(|e| retired(e) && root().join(e["python_file"].as_str().unwrap()).exists())
    {
        Some(i) => i,
        None => {
            let i = entries
                .iter()
                .position(retired)
                .expect("a retired non-inline entry");
            overlay.insert(
                entries[i]["python_file"].as_str().unwrap().to_string(),
                Some(host_source(&entries[i])),
            );
            i
        }
    };
    entries[i]["status"] = json!("twin");
    (i, overlay)
}

#[test]
fn committed_ledger_passes_against_this_tree() {
    let committed =
        fs::read_to_string(root().join("native/source_tools/src/python_retirement.json")).unwrap();
    assert_eq!(
        committed, LEDGER,
        "the compiled ledger is the committed ledger"
    );
    let problems = evaluate(&ledger(), &tree(BTreeMap::new()), &adapters());
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn reintroducing_any_retired_symbol_is_red() {
    let ledger = ledger();
    let retired: Vec<&Value> = ledger["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["status"] == "retired" && e["inline"] != json!(true))
        .collect();
    assert!(
        !retired.is_empty(),
        "the ledger records at least one retirement"
    );
    for entry in retired {
        let file = entry["python_file"].as_str().unwrap();
        for symbol in entry["symbols"].as_array().unwrap() {
            let symbol = symbol.as_str().unwrap();
            let original = tree(BTreeMap::new())(file).unwrap_or_default();
            let revived = match symbol.split_once('.') {
                Some((class, method)) => {
                    format!("{original}\nclass {class}:\n    def {method}(self):\n        pass\n")
                }
                None => format!("{original}\n\ndef {symbol}():\n    pass\n"),
            };
            let read = tree(BTreeMap::from([(file.to_string(), Some(revived))]));
            let problems = evaluate(&ledger, &read, &adapters());
            assert!(
                problems
                    .iter()
                    .any(|p| p.contains(&format!("retired symbol `{symbol}`"))),
                "reviving {file}:{symbol} must be RED: {problems:#?}"
            );
        }
    }
}

#[test]
fn dropping_any_adapter_entry_is_red() {
    let base = ledger();
    let entries = base["entries"].as_array().unwrap();
    let mut adapters_seen = 0;
    for (i, entry) in entries.iter().enumerate() {
        let Some(adapter) = entry["native_adapter"].as_str() else {
            continue;
        };
        if entry["status"] == "retired" {
            continue;
        }
        let read = tree(BTreeMap::new());
        // Adapters deleted with the Blender host have no fallback left to drop; only a
        // host-removed entry may name an absent adapter.
        let Some(source) = read(adapter) else {
            assert_eq!(
                entry["status"], "host-removed",
                "only a host-removed entry may name the absent adapter {adapter}"
            );
            continue;
        };
        let has_markers = !fallback_markers(&source).is_empty();
        let others = entries
            .iter()
            .enumerate()
            .any(|(j, e)| j != i && e["native_adapter"] == adapter && e["status"] != "retired");
        if !has_markers || others {
            continue;
        }
        adapters_seen += 1;
        let mut mutant = base.clone();
        mutant["entries"].as_array_mut().unwrap().remove(i);
        let problems = evaluate(&mutant, &read, &adapters());
        assert!(
            problems
                .iter()
                .any(|p| p.starts_with(adapter) && p.contains("Python fallback")),
            "dropping the only entry for {adapter} must be RED: {problems:#?}"
        );
    }
    // Each retirement removes an adapter's fallback; pin the exact count so the loop is
    // never vacuous and a new fallback adapter is noticed (6 -> 5 -> 4 -> 3: native_display, native_arclength, native_intersect retired;
    // 3 -> 4: native_nearest's curve-sampling fallback recorded as a twin at gate29;
    // 4 -> 3: that fallback retired, Rust samples ArcCurve, PolyCurve and BrepEdge;
    // 3 -> 1: command-search, OBJ-reader diagnostics and osnap Near twins retired, leaving
    // native_selection's screen static-scoring fallback as its only live entry;
    // 1 -> 0: gate 32 osa retired that screen static-scoring fallback).
    assert_eq!(
        adapters_seen, 0,
        "fallback adapters exercised: {adapters_seen}"
    );
    // With no live fallback left, keep the rule exercised: a fallback marker added to a
    // real adapter that no ledger entry covers must be RED.
    // The Blender host removal deleted every narwhal3d/native_*.py adapter, so a
    // reintroduced one is the case to catch: it must be RED as soon as it shows a
    // fallback marker, even with no ledger entry naming it.
    let mut all = adapters();
    let adapter = all
        .first()
        .cloned()
        .unwrap_or_else(|| "narwhal3d/native_reintroduced.py".to_string());
    if all.is_empty() {
        all.push(adapter.clone());
    }
    let original = tree(BTreeMap::new())(&adapter).unwrap_or_default();
    let revived = format!(
        "{original}\n\ndef _revived():\n    \"\"\"Return a validated native drawing dictionary, or None for Python fallback.\"\"\"\n"
    );
    let read = tree(BTreeMap::from([(adapter.clone(), Some(revived))]));
    let problems = evaluate(&base, &read, &all);
    assert!(
        problems
            .iter()
            .any(|p| p.starts_with(&adapter) && p.contains("Python fallback")),
        "an uncovered fallback in {adapter} must be RED: {problems:#?}"
    );
}

#[test]
fn stale_twin_missing_issue_missing_evidence_are_red() {
    let mut base = ledger();
    let (first_twin, overlay) = twin_fixture(&mut base);
    let read = tree(overlay);
    let red = |mutate: &dyn Fn(&mut Value), needle: &str| {
        let mut m = base.clone();
        mutate(&mut m["entries"][first_twin]);
        let problems = evaluate(&m, &read, &adapters());
        assert!(
            problems.iter().any(|p| p.contains(needle)),
            "{needle}: {problems:#?}"
        );
    };
    red(&|e| e["issue"] = Value::Null, "has no tracking issue");
    red(
        &|e| e["evidence"]["tests"] = json!([]),
        "no parity evidence",
    );
    red(
        &|e| e["evidence"]["tests"] = json!(["spike/no_such_test.py"]),
        "does not exist",
    );
    red(
        &|e| e["symbols"] = json!(["_no_such_symbol_anywhere"]),
        "is not defined",
    );
    red(
        &|e| {
            e["status"] = json!("retire-ready");
            e["evidence"]["mutants"] = json!([]);
        },
        "requires evidence.mutants",
    );
    red(&|e| e["status"] = json!("done"), "is not one of");
    red(
        &|e| e["native_replacement"] = json!("native/no_such_crate/src/x.rs"),
        "native replacement",
    );
}

#[test]
fn dead_code_replacement_is_only_for_retired_entries_with_a_reason() {
    let base = ledger();
    let entries = base["entries"].as_array().unwrap();
    let dead = entries
        .iter()
        .position(|e| {
            e["status"] == "retired"
                && e["native_replacement"]
                    .as_str()
                    .is_some_and(|n| n.starts_with(DEAD_CODE))
        })
        .expect("the ledger records at least one dead-code retirement");
    // Any entry that is not `retired` must name a replacement (the ledger's last twins
    // went with the Blender host in gate 51; a `host-removed` entry is held the same way).
    let twin = entries
        .iter()
        .position(|e| e["status"] != "retired")
        .expect("the ledger records at least one non-retired entry");
    let read = tree(BTreeMap::new());
    assert!(evaluate(&base, &read, &adapters()).is_empty());
    let red = |index: usize, value: Value, needle: &str| {
        let mut m = base.clone();
        m["entries"][index]["native_replacement"] = value;
        let problems = evaluate(&m, &read, &adapters());
        assert!(
            problems.iter().any(|p| p.contains(needle)),
            "{needle}: {problems:#?}"
        );
    };
    red(
        twin,
        json!("none: a twin always has a replacement"),
        "only a `retired` entry may name no native replacement",
    );
    red(dead, json!(DEAD_CODE), "must say why the code was dead");
    red(
        dead,
        json!("nothing"),
        "native replacement `nothing` does not exist",
    );
}

#[test]
fn deleting_a_retired_entrys_evidence_is_red() {
    let base = ledger();
    let i = base["entries"]
        .as_array()
        .unwrap()
        .iter()
        .position(|e| {
            // An evidence test the host removal deleted is already absent; pick one
            // that is still on disk so deleting it is a real change.
            e["status"] == "retired"
                && !base["host_removal"]["removed_tests"]
                    .as_array()
                    .unwrap()
                    .contains(&e["evidence"]["tests"][0])
        })
        .unwrap();
    let test = base["entries"][i]["evidence"]["tests"][0]
        .as_str()
        .unwrap()
        .split("::")
        .next()
        .unwrap()
        .to_string();
    let read = tree(BTreeMap::from([(test.clone(), None)]));
    let problems = evaluate(&base, &read, &adapters());
    assert!(
        problems
            .iter()
            .any(|p| p.contains(&format!("`{test}` does not exist"))),
        "{problems:#?}"
    );
}

#[test]
fn fallback_markers_match_established_patterns_only() {
    for positive in [
        "    except Exception:  # noqa: BLE001 -- the Python recursion remains the fallback",
        "    except Exception:  # noqa: BLE001 -- command entry retains Python fallback",
        "    \"\"\"Return a validated native drawing dictionary, or None for Python fallback.\"\"\"",
        "    ``None`` requests the complete Python fallback.",
        "    \"\"\"True/False from Rust, or None to fall back.\"\"\"",
        "    \"\"\"Return nearest visible ``(i, d)`` or fallback.\"\"\"",
        "fails, so the caller runs its complete Python fallback.",
    ] {
        assert_eq!(fallback_markers(positive).len(), 1, "{positive}");
    }
    for negative in [
        "No Python fallback layout engine is constructed here.",
        "    raise RuntimeError(\"native macro planner unavailable; no Python fallback\")",
        "No development /tmp path, build invocation or fallback implementation is used.",
        "    \"\"\"Classify a key via the native policy export (no Python fallback).\"\"\"",
        "def available():",
    ] {
        assert!(fallback_markers(negative).is_empty(), "{negative}");
    }
}

#[test]
fn definitions_cover_functions_classes_methods_and_constants() {
    let src = "X = 1\nY: int = 2\nasync def f():\n    pass\nclass C:\n    def m(self):\n        pass\n\ndef g():\n    def inner():\n        pass\n";
    for yes in ["X", "Y", "f", "C", "C.m", "g"] {
        assert!(defines(src, yes), "{yes}");
    }
    for no in ["inner", "m", "C.n", "Z", "D.m", "fx"] {
        assert!(!defines(src, no), "{no}");
    }
}

#[test]
fn inline_retirement_needs_its_hosts_and_a_note() {
    let mut base = ledger();
    // A recorded inline retirement whose host file still exists; once none is left (the
    // MCP launcher, the last host, was deleted whole), a retired entry is made inline over
    // an overlay file that still defines its hosts.
    let entries = base["entries"].as_array_mut().unwrap();
    let mut overlay = BTreeMap::new();
    let i = match entries.iter().position(|e| {
        e["status"] == "retired"
            && e["inline"] == json!(true)
            && root().join(e["python_file"].as_str().unwrap()).exists()
    }) {
        Some(i) => i,
        None => {
            let i = entries
                .iter()
                .position(|e| e["status"] == "retired" && e.get("inline").is_none())
                .expect("a retired entry");
            entries[i]["inline"] = json!(true);
            entries[i]["note"] = json!("fixture: a fallback body was deleted");
            overlay.insert(
                entries[i]["python_file"].as_str().unwrap().to_string(),
                Some(host_source(&entries[i])),
            );
            i
        }
    };
    let read = tree(overlay);
    let red = |mutate: &dyn Fn(&mut Value), needle: &str| {
        let mut m = base.clone();
        mutate(&mut m["entries"][i]);
        let problems = evaluate(&m, &read, &adapters());
        assert!(
            problems.iter().any(|p| p.contains(needle)),
            "{needle}: {problems:#?}"
        );
    };
    red(
        &|e| e["symbols"] = json!(["_no_such_host_anywhere"]),
        "inline-retired host",
    );
    red(&|e| e["note"] = json!(""), "needs a `note`");
    red(
        &|e| e["evidence"]["mutants"] = json!([]),
        "requires evidence.mutants",
    );
    // Without the inline flag the remaining hosts read as revived retired symbols.
    red(
        &|e| {
            e.as_object_mut().unwrap().remove("inline");
        },
        "retired symbol",
    );
}

#[test]
fn reviewed_ui_inline_policy_is_ledgered() {
    let value = ledger();
    let entries = value["entries"].as_array().unwrap();
    for (id, issue) in [
        ("library-panel-inline-policy", 388),
        ("ai-panel-inline-policy", 378),
        ("ai-transcript-inline-layout", 378),
    ] {
        let found = entries.iter().find(|e| e["id"] == id);
        assert!(
            found.is_some(),
            "reviewed inline retirement {id} must remain inventoried"
        );
        let entry = found.unwrap();
        assert_eq!(entry["status"], "retired");
        // An inline retirement stays inline while its host file exists; once the Blender
        // host deleted that file the whole host is gone and the entry must say so.
        let host = entry["python_file"].as_str().unwrap();
        if root().join(host).exists() {
            assert_eq!(entry["inline"], true);
        } else {
            assert!(
                entry.get("inline").is_none(),
                "{id}: inline flag on a deleted host"
            );
            assert!(
                entry["note"]
                    .as_str()
                    .unwrap()
                    .contains("Host file deleted with the Blender host"),
                "{id}: host deletion unrecorded"
            );
        }
        assert_eq!(entry["issue"], issue);
    }
}

#[test]
fn tooling_retirement_paths_are_scoped_and_reintroduction_is_rejected() {
    for file in [
        "scripts/build_document_core.py",
        "spike/test_document_core_artifacts.py",
    ] {
        let value = json!({"schema": 1, "entries": [{
            "id": "tooling-fixture", "python_file": file, "symbols": ["build"],
            "native_replacement": "native/tool.rs", "status": "retired",
            "evidence": {"tests": ["native/test.rs::parity"], "mutants": ["fixture"]}
        }]});
        let read = |p: &str| match p {
            "native/tool.rs" | "native/test.rs" => Some(String::new()),
            _ => None,
        };
        assert!(evaluate(&value, &read, &[]).is_empty());
        let revived = |p: &str| {
            if p == file {
                Some("def build():\n    pass\n".to_string())
            } else {
                read(p)
            }
        };
        assert!(evaluate(&value, &revived, &[])
            .iter()
            .any(|p| p.contains("retired symbol `build`")));
        for invalid in [
            "tools/build.py",
            "/scripts/build.py",
            "scripts/../build.py",
            "scripts/./build.py",
            "scripts//build.py",
            "scripts/build.rs",
            "scripts/sub\\build.py",
        ] {
            let mut mutant = value.clone();
            mutant["entries"][0]["python_file"] = json!(invalid);
            assert!(
                evaluate(&mutant, &read, &[])
                    .iter()
                    .any(|p| p.contains("repository-relative Python path")),
                "{invalid}"
            );
        }
    }
}

#[test]
fn document_core_deleted_python_files_remain_ledgered() {
    let value = ledger();
    let entries = value["entries"].as_array().unwrap();
    for (id, file, bytes) in [
        (
            "document-core-artifact-builder",
            "scripts/build_document_core.py",
            18_187,
        ),
        (
            "document-core-artifact-verifier",
            "scripts/verify_document_core.py",
            24_459,
        ),
        (
            "document-core-artifact-python-tests",
            "spike/test_document_core_artifacts.py",
            21_519,
        ),
    ] {
        let matching: Vec<_> = entries.iter().filter(|e| e["id"] == id).collect();
        assert_eq!(
            matching.len(),
            1,
            "retirement slice {id} must remain unique"
        );
        let entry = matching[0];
        assert_eq!(entry["python_file"], file);
        assert_eq!(entry["status"], "retired");
        assert_eq!(entry["issue"], 342);
        assert_eq!(entry["bytes"], bytes);
        assert!(
            !root().join(file).exists(),
            "deleted tooling must not return: {file}"
        );
    }
}

/// Qualify the three newly owned slices independently of the much larger generic
/// campaign; use the real ledger entries and real evidence/source reads.
#[test]
fn document_core_owned_retired_symbols_are_rejected() {
    let full = ledger();
    let owned: Vec<_> = full["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| {
            e["id"]
                .as_str()
                .unwrap()
                .starts_with("document-core-artifact")
        })
        .cloned()
        .collect();
    assert_eq!(owned.len(), 3);
    let mut cases = 0;
    for entry in owned {
        let scoped = json!({"schema": 1, "entries": [entry.clone()]});
        assert!(evaluate(&scoped, &tree(BTreeMap::new()), &[]).is_empty());
        let file = entry["python_file"].as_str().unwrap();
        let start = std::time::Instant::now();
        for symbol in entry["symbols"].as_array().unwrap() {
            let symbol = symbol.as_str().unwrap();
            let revived = format!("def {symbol}():\n    pass\n");
            let read = tree(BTreeMap::from([(file.to_owned(), Some(revived))]));
            let problems = evaluate(&scoped, &read, &[]);
            assert!(
                problems
                    .iter()
                    .any(|p| p.contains(&format!("retired symbol `{symbol}`"))),
                "{file}:{symbol}: {problems:#?}"
            );
            cases += 1;
        }
        eprintln!(
            "owned retirement {file}: {} symbols, {:?}",
            entry["symbols"].as_array().unwrap().len(),
            start.elapsed()
        );
    }
    assert_eq!(cases, 49);
}

#[test]
fn selection_core_deleted_python_files_remain_ledgered() {
    let value = ledger();
    let entries = value["entries"].as_array().unwrap();
    for (id, file, bytes) in [
        (
            "selection-core-artifact-builder",
            "scripts/build_selection_core.py",
            7_660,
        ),
        (
            "selection-core-artifact-verifier",
            "scripts/verify_selection_core.py",
            15_641,
        ),
        (
            "selection-core-artifact-python-tests",
            "spike/test_selection_core_packaging.py",
            4_614,
        ),
    ] {
        let matching: Vec<_> = entries.iter().filter(|e| e["id"] == id).collect();
        assert_eq!(
            matching.len(),
            1,
            "retirement slice {id} must remain unique"
        );
        let entry = matching[0];
        assert_eq!(entry["python_file"], file);
        assert_eq!(entry["status"], "retired");
        assert_eq!(entry["issue"], 339);
        assert_eq!(entry["bytes"], bytes);
        assert!(
            !root().join(file).exists(),
            "deleted tooling must not return: {file}"
        );
    }
}

#[test]
fn selection_core_activation_script_remains_ledgered() {
    let value = ledger();
    let file = "native/selection_core/qualify_snap_activation.py";
    let entries: Vec<_> = value["tooling_entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["python_file"] == file)
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["issue"], 339);
    assert_eq!(entries[0]["bytes"], 22_751);
    assert!(!root().join(file).exists(), "{file} must not return");
}

/// Qualify the three newly owned slices independently of the much larger generic
/// campaign; use the real ledger entries and real evidence/source reads.
#[test]
fn selection_core_owned_retired_symbols_are_rejected() {
    let full = ledger();
    let owned: Vec<_> = full["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| {
            e["id"]
                .as_str()
                .unwrap()
                .starts_with("selection-core-artifact")
        })
        .cloned()
        .collect();
    assert_eq!(owned.len(), 3);
    let mut cases = 0;
    for entry in owned {
        let scoped = json!({"schema": 1, "entries": [entry.clone()]});
        assert!(evaluate(&scoped, &tree(BTreeMap::new()), &[]).is_empty());
        let file = entry["python_file"].as_str().unwrap();
        let start = std::time::Instant::now();
        for symbol in entry["symbols"].as_array().unwrap() {
            let symbol = symbol.as_str().unwrap();
            let revived = format!("def {symbol}():\n    pass\n");
            let read = tree(BTreeMap::from([(file.to_owned(), Some(revived))]));
            let problems = evaluate(&scoped, &read, &[]);
            assert!(
                problems
                    .iter()
                    .any(|p| p.contains(&format!("retired symbol `{symbol}`"))),
                "{file}:{symbol}: {problems:#?}"
            );
            cases += 1;
        }
        eprintln!(
            "owned retirement {file}: {} symbols, {:?}",
            entry["symbols"].as_array().unwrap().len(),
            start.elapsed()
        );
    }
    assert_eq!(cases, 55);
}

#[test]
fn tooling_retirement_requires_absent_files_and_real_evidence() {
    let mut value = ledger();
    value["tooling_entries"] = json!([{
        "id": "observer-tooling-contract-fixture", "status": "retired",
        "python_file": "scripts/check_document_observer.py", "bytes": 1,
        "native_replacement": "native/document_observer/tests/src/gate.rs",
        "evidence": {"tests": ["native/document_observer/tests/tests/gate_contracts.rs"],
            "mutants": ["test-only evidence fixture"]}
    }]);
    let read = tree(BTreeMap::new());
    assert!(evaluate(&value, &read, &adapters()).is_empty());
    let restored = tree(BTreeMap::from([(
        "scripts/check_document_observer.py".into(),
        Some("# reintroduced".into()),
    )]));
    assert!(evaluate(&value, &restored, &adapters())
        .iter()
        .any(|p| p.contains("was reintroduced")));
    for (key, replacement, needle) in [
        ("python_file", json!("native/../private.py"), "safe tooling"),
        ("status", json!("twin"), "retired status"),
        ("bytes", json!(0), "measured bytes"),
        (
            "native_replacement",
            json!("native/missing.rs"),
            "native replacement",
        ),
        (
            "evidence",
            json!({"tests": [], "mutants": []}),
            "parity tests",
        ),
        (
            "evidence",
            json!({"tests": ["native/document_observer/tests/tests/gate_contracts.rs"], "mutants": []}),
            "observed RED",
        ),
    ] {
        let mut mutant = value.clone();
        mutant["tooling_entries"][0][key] = replacement;
        assert!(
            evaluate(&mutant, &read, &adapters())
                .iter()
                .any(|p| p.contains(needle)),
            "{key}"
        );
    }
}

#[test]
fn observer_tooling_ledger_covers_all_seven_deleted_files() {
    let value = ledger();
    let expected = [
        "native/document_observer/qualify.py",
        "native/document_observer/qualify_lifetime.py",
        "scripts/check_document_observer.py",
        "scripts/stage_document_observer.py",
        "spike/test_document_observer_gate.py",
        "spike/test_document_observer_package.py",
        "spike/test_document_observer_qualify.py",
    ];
    let entries = value["tooling_entries"].as_array().expect("tooling ledger");
    for file in expected {
        assert_eq!(
            entries
                .iter()
                .filter(|entry| entry["python_file"] == file)
                .count(),
            1,
            "{file}"
        );
    }
}

fn first_host_removed(ledger: &Value) -> usize {
    ledger["entries"]
        .as_array()
        .unwrap()
        .iter()
        .position(|e| e["status"] == "host-removed")
        .expect("the Blender host removal flips its twins to host-removed")
}

#[test]
fn host_removed_twin_whose_python_returns_is_red() {
    let base = ledger();
    let i = first_host_removed(&base);
    let file = base["entries"][i]["python_file"]
        .as_str()
        .unwrap()
        .to_string();
    let read = tree(BTreeMap::from([(file.clone(), Some(String::new()))]));
    let problems = evaluate(&base, &read, &adapters());
    assert!(
        problems
            .iter()
            .any(|p| p.contains(&format!("`host-removed` python_file {file} still exists"))),
        "{problems:#?}"
    );
}

#[test]
fn host_removed_needs_the_removal_record_an_issue_and_a_native_replacement() {
    let base = ledger();
    let i = first_host_removed(&base);
    let mut no_record = base.clone();
    no_record.as_object_mut().unwrap().remove("host_removal");
    let problems = evaluate(&no_record, &tree(BTreeMap::new()), &adapters());
    assert!(
        problems
            .iter()
            .any(|p| p.contains("needs the ledger's `host_removal` record")),
        "{problems:#?}"
    );
    let mut no_issue = base.clone();
    no_issue["entries"][i]["issue"] = json!(0);
    let problems = evaluate(&no_issue, &tree(BTreeMap::new()), &adapters());
    assert!(
        problems.iter().any(|p| p.contains("has no tracking issue")),
        "{problems:#?}"
    );
    let mut dead = base.clone();
    dead["entries"][i]["native_replacement"] = json!(format!("{DEAD_CODE} unreachable"));
    let problems = evaluate(&dead, &tree(BTreeMap::new()), &adapters());
    assert!(
        problems
            .iter()
            .any(|p| p.contains("only a `retired` entry may name no native replacement")),
        "{problems:#?}"
    );
}

#[test]
fn a_removed_test_that_still_exists_or_an_unlisted_missing_test_is_red() {
    let base = ledger();
    // The first removed test an entry cites as evidence (some are recorded only because
    // their feature was deleted, and no entry cites them).
    let cited = |t: &str| {
        base["entries"].as_array().unwrap().iter().any(|e| {
            e["evidence"]["tests"]
                .as_array()
                .is_some_and(|ts| ts.iter().any(|x| x == t))
        })
    };
    let removed = base["host_removal"]["removed_tests"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .find(|t| cited(t))
        .expect("a removed test cited as evidence")
        .to_string();
    let read = tree(BTreeMap::from([(removed.clone(), Some(String::new()))]));
    let problems = evaluate(&base, &read, &adapters());
    assert!(
        problems
            .iter()
            .any(|p| p.contains(&format!("removed test `{removed}` still exists"))),
        "{problems:#?}"
    );
    // Dropping a path from removed_tests makes the entries citing it RED again.
    let mut unlisted = base.clone();
    unlisted["host_removal"]["removed_tests"]
        .as_array_mut()
        .unwrap()
        .retain(|t| t != &json!(removed));
    let problems = evaluate(&unlisted, &tree(BTreeMap::new()), &adapters());
    assert!(
        problems.iter().any(
            |p| p.contains(&format!("evidence test `{removed}` does not exist"))
                || p.contains("requires existing parity tests")
        ),
        "{problems:#?}"
    );
}
