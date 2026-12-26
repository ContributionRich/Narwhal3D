//! Native source-policy assertions over Rust, shell and data sources.
use crate::*;
fn source(root: &Path, inputs: &Value, path: &str) -> Result<String, String> {
    inputs
        .get(path)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .map(Ok)
        .unwrap_or_else(|| fs::read_to_string(root.join(path)).map_err(|e| format!("{path}: {e}")))
}
pub fn inputs(root: &Path, name: &str) -> Result<Vec<String>, String> {
    let mut p = match name {
        "history_acceptance_is_native_and_host_replay_is_retained" => vec![
            "native/application_core/tests/data/history30_trace.json".into(),
            "native/application_core/tests/history30_golden.rs".into(),
        ],
        "string_planner_does_not_replay_public_token_builder" => Vec::new(),
        "finished_lane_public_dependencies" => {
            let mut p = vec![
                "native/source_tools/src/linux_native_build.rs".to_string(),
                UI_CORE_CONTRACT.to_string(),
            ];
            p.extend(ui_core_export_sources(root)?);
            p
        }
        "ui_documentation_describes_mandatory_native_policy" => {
            vec!["native/ui_core/README.md".into()]
        }
        "finished_lane_harness_order_and_modes" => vec!["run_tests.sh".into()],
        "required_cores_precede_blender_callers" => vec!["run_tests.sh".into()],
        "retired_public_oracles_are_data_and_rust_only" => Vec::new(),
        _ => return Err(format!("unknown native policy case: {name}")),
    };
    p.sort();
    p.dedup();
    Ok(p)
}
/// The UI-core release contract: export list and required crate sources.
const UI_CORE_CONTRACT: &str = "native/source_tools/src/release_ui_core.json";
/// Tracked Rust sources of native/ui_core/src, the tree the UI export list is derived from.
fn ui_core_export_sources(root: &Path) -> Result<Vec<String>, String> {
    Ok(recursive_files(root, "native/ui_core/src", &config())?
        .into_iter()
        .filter(|p| p.ends_with(".rs"))
        .collect())
}
/// Names of `#[no_mangle]` functions: the first `fn name` after each attribute.
fn no_mangle_functions(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut pending = false;
    for line in text.lines() {
        let t = line.trim_start();
        if t.starts_with("//") {
            continue;
        }
        if t.starts_with("#[no_mangle]") || t.starts_with("#[unsafe(no_mangle)]") {
            pending = true;
            continue;
        }
        if pending {
            if let Some(i) = t.find("fn ") {
                let name: String = t[i + 3..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    out.push(name);
                    pending = false;
                }
            }
        }
    }
    out
}

pub fn check(root: &Path, c: &Value, name: &str, files: &Value) -> Result<Value, String> {
    let mut out = checks::Checks::default();
    let selected: BTreeSet<_> = ["NATIVE_FILES", "TEST_FILES", "LAUNCH_FILES"]
        .iter()
        .flat_map(|k| strings(&c[*k]))
        .collect();
    let required: BTreeSet<_> = strings(&c["REQUIRED"]).into_iter().collect();
    let mut check = |ok, label: &str| out.check(ok, label);
    match name {
        "retired_public_oracles_are_data_and_rust_only" => {
            for n in [
                "alias_reference",
                "units_reference",
                "interpolate_reference",
                "test_interpolate_math_owned",
                "bearing_reference",
                "unitformat_reference",
                "joinchain_reference",
                "rebuild_reference",
                "test_python_norm_owned",
                "test_rust_history_trace",
            ] {
                check(
                    !root.join(format!("spike/{n}.py")).exists(),
                    &format!("retired oracle absent: {n}"),
                );
            }
            for n in [
                "alias",
                "unit",
                "interpolate",
                "svgpath",
                "calc",
                "coords",
                "bearing",
                "unitformat",
                "macro",
                "joinchain",
                "rebuild",
                "blend",
                "norm",
                "nurbs",
                "arclength",
            ] {
                check(
                    strings(&c["NATIVE_FILES"])
                        .contains(&format!("native/pure_core/tests/{n}_golden.rs")),
                    &format!("Rust golden selected: {n}"),
                );
            }
        }
        "history_acceptance_is_native_and_host_replay_is_retained" => {
            for p in [
                "native/application_core/tests/history30_golden.rs",
                "native/application_core/tests/data/history30_trace.json",
                "native/application_core/tests/data/history30_trace.provenance.json",
            ] {
                check(selected.contains(p) && required.contains(p), p)
            }
            let d: Value = serde_json::from_str(&source(
                root,
                files,
                "native/application_core/tests/data/history30_trace.json",
            )?)
            .map_err(|e| e.to_string())?;
            check(
                d.as_array().is_some_and(|a| a.len() == 350),
                "350 original history cases",
            );
            // The Blender host's replay of this trace was deleted with the host; the
            // native golden replays every case.
            check(
                source(
                    root,
                    files,
                    "native/application_core/tests/history30_golden.rs",
                )?
                .contains("history30_trace.json"),
                "native history replay retained",
            );
        }
        "string_planner_does_not_replay_public_token_builder" => {
            // The macro_plan host wrapper is deleted; nothing in the app planned through it.
            for module in ["macro_plan", "native_macro_plan"] {
                check(
                    !root.join(format!("narwhal3d/{module}.py")).exists(),
                    &format!("deleted host wrapper stays absent: {module}"),
                );
            }
        }
        "finished_lane_public_dependencies" => {
            // The export and required-source lists live in the release contract shared by the
            // Python builder and the Rust release verifiers; the builder must load it.
            let builder = source(root, files, "native/source_tools/src/linux_native_build.rs")?;
            check(
                builder.contains("windows_release::ui_core_source_receipt"),
                "linux_native_build.rs stages the shared UI-core release contract receipt",
            );
            let contract: Value = serde_json::from_str(&source(root, files, UI_CORE_CONTRACT)?)
                .map_err(|e| format!("{UI_CORE_CONTRACT}: {e}"))?;
            let exports = contract["exports"].clone();
            let sources = contract["required_source"].clone();
            // Counts are derived from the tree, never pinned: the export list must be exactly
            // the set of `#[no_mangle]` functions in native/ui_core/src, without duplicates.
            let listed = strings(&exports);
            let listed_set: BTreeSet<_> = listed.iter().cloned().collect();
            let mut defined = BTreeSet::new();
            for p in ui_core_export_sources(root)? {
                defined.extend(no_mangle_functions(&source(root, files, &p)?));
            }
            check(
                !defined.is_empty() && listed.len() == listed_set.len(),
                "UI exports listed once each",
            );
            for name in defined.symmetric_difference(&listed_set) {
                check(
                    false,
                    &format!("UI export list matches #[no_mangle] source: {name}"),
                );
            }
            check(
                listed_set == defined,
                "UI exports derived from ui_core source",
            );
            let required_list = strings(&sources);
            check(
                !required_list.is_empty()
                    && required_list.iter().collect::<BTreeSet<_>>().len() == required_list.len(),
                "required UI sources listed once each",
            );
            for p in strings(&sources) {
                let p = format!("native/ui_core/{p}");
                check(selected.contains(&p) && required.contains(&p), &p)
            }
            for stem in ["model", "consumers", "gui", "mutations"] {
                let p = format!("spike/test_ui_transcript_{stem}.py");
                check(selected.contains(&p) && required.contains(&p), &p)
            }
            for stem in [
                "exit",
                "reachability",
                "presentation",
                "lifetime_gui",
                "settings",
                "visible",
                "x11",
            ] {
                let p = format!("spike/test_ai_v8_{stem}.py");
                check(selected.contains(&p) && required.contains(&p), &p)
            }
            // Plans, lifetime and long-session policy run as automation_core contracts.
            for stem in ["plan", "review", "session"] {
                let p = format!("native/automation_core/src/workflow_{stem}_tests.rs");
                check(selected.contains(&p) && required.contains(&p), &p)
            }
            for file in [
                "Cargo.lock",
                "Cargo.toml",
                "README.md",
                "src/additional.rs",
                "src/additional_catalog_provenance_v1.json",
                "src/additional_catalog_v1.json",
                "src/anchor_overrides_v1.json",
                "src/catalog.json",
                "src/catalog.rs",
                "src/discovery.rs",
                "src/fixtures.rs",
                "src/lib.rs",
                "src/main.rs",
                "src/overrides.rs",
                "tests/cli.rs",
                "tests/registration.rs",
            ] {
                let p = format!("native/automation_test_driver/{file}");
                check(selected.contains(&p) && required.contains(&p), &p)
            }
            // launch/check_native.py was the Blender host's preflight; it was deleted with
            // the Blender host and must not return.
            check(
                !selected.iter().any(|p| p == "launch/check_native.py"),
                "launch/check_native.py retired",
            )
        }
        "ui_documentation_describes_mandatory_native_policy" => {
            let s = source(root, files, "native/ui_core/README.md")?;
            for p in [
                "Editor, popup and transcript require native support",
                "every export listed in `UI_CORE_EXPORTS`",
                "invalidates an older source-pinned receipt",
            ] {
                check(s.contains(p), p)
            }
            for p in [
                "complete original Python implementation remains the default",
                "use one-way atomic legacy handover",
                "Other Unicode versions use a named complete legacy path",
                "Python hands over oversized text operations",
            ] {
                check(!s.contains(p), p)
            }
        }
        "finished_lane_harness_order_and_modes" => {
            let s = source(root, files, "run_tests.sh")?;
            let pos = |p: &str| {
                s.find(p)
                    .ok_or_else(|| format!("harness marker missing: {p}"))
            };
            let ui = pos("# UI core source qualification")?;
            for marker in [
                "scripts/source_tools.sh pure-gate",
                "scripts/source_tools.sh app-gate --stage-dev",
                "export NARWHAL_PURE_CORE=",
                "export NARWHAL_APPLICATION_CORE=",
            ] {
                check(pos(marker)? < ui, marker)
            }
            let allowed = [
                r#"run "AI native HTTP physical cancellation + mutations" "$PYTHON" spike/test_ai_http_cancel_native.py --library "$AUTOMATION_LIBRARY" --mutations"#,
                r#"--observer-library "$OBSERVER_DIR/_narwhal_document_observer.so" --observer-receipt "$OBSERVER_DIR/build.json" --mutations"#,
                r#"--observer-receipt "${COMPACT_VERIFY_RECEIPTS[0]}" --compact --large-fixture "$RUN_SCRATCH/compact-observer/large.3dm" --mutations"#,
                // Snapshot-SDK observer qualification: compiled mutants under its own output
                // root; stages only into the mirror block's disposable application copy.
                r#"--core "$NARWHAL_APPLICATION_CORE" --output-root "$MIRROR_WORK/observer-qualification" --mutations --stage-dev"#,
                r#""$AUTOMATION_DRIVER_TARGET/debug/automation-test-driver" --suite "$suite" --mutations \"#,
                // Compact packaged admission: copies a fake app root into its own /var/tmp
                // TemporaryDirectory and mutates only that copy.
                r#"--core "$NARWHAL_APPLICATION_CORE" --mutations"#,
            ];
            for line in s.lines().filter(|l| l.contains("--mutations")) {
                check(
                    allowed.contains(&line.trim()),
                    "only reviewed isolated mutation drivers",
                )
            }
            check(
                s.contains("for suite in box plan v4 v6 v7 v8; do"),
                "for suite in box plan v4 v6 v7 v8; do",
            );
            pos("# End UI core GUI drivers.")?;
            // The Blender-host Python suites (the AI live drivers, close cases and the
            // transcript GUI) were deleted with the Blender host; none may return.
            check(
                !s.contains("test_ui_transcript_mutations.py")
                    && !s.contains("spike/test_ai_v8_native.py")
                    && !s.contains("spike/test_ui_transcript_gui.py")
                    && !s.contains("for close_case in close_review close_request;")
                    && !s.contains("for suite in model consumers;")
                    && !s.contains("for suite in editor popup_failure"),
                "retired drivers absent",
            );
        }
        "required_cores_precede_blender_callers" => {
            let s = source(root, files, "run_tests.sh")?;
            let first = s
                .find("run \"Rust selection adapter/UI\"")
                .ok_or("selection adapter marker missing")?;
            for m in [
                "export NARWHAL_UI_CORE_LIBRARY=",
                "export NARWHAL_APPLICATION_CORE=",
                "export NARWHAL_HISTORY_CORE=",
            ] {
                check(s.find(m).is_some_and(|i| i < first), m)
            }
            check(
                s.matches("scripts/source_tools.sh app-gate --stage-dev")
                    .count()
                    == 1,
                "single application core admission",
            );
            check(
                s.matches("spike/test_native_only_policy.py").count() == 1,
                "single host/native policy suite",
            );
        }
        _ => return Err(format!("unknown native policy case: {name}")),
    }
    Ok(out.finish())
}
