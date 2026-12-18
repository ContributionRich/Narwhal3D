//! Native source-policy assertions; compiler AST inspection, never Python evaluation.
use crate::*;
include!("policy_sets.rs");
fn source(root: &Path, inputs: &Value, path: &str) -> Result<String, String> {
    inputs
        .get(path)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .map(Ok)
        .unwrap_or_else(|| fs::read_to_string(root.join(path)).map_err(|e| format!("{path}: {e}")))
}
fn nodes(v: &Value) -> Vec<&Value> {
    let mut out = Vec::new();
    python_sdk::walk(v, &mut out);
    out
}
fn tree(root: &Path, inputs: &Value, path: &str) -> Result<Value, String> {
    python_sdk::parse(root, source(root, inputs, path)?.as_bytes(), path)
}
fn named<'a>(tree: &'a Value, kind: &str, name: &str) -> Result<&'a Value, String> {
    tree["body"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|n| n["_type"] == kind && n["name"] == name)
        .ok_or_else(|| format!("missing {kind} {name}"))
}
pub fn inputs(root: &Path, name: &str) -> Result<Vec<String>, String> {
    let mut p = match name {
        "product_has_no_retired_engine_or_archive_resolver" => {
            let mut p = PRODUCT_FILES
                .iter()
                .map(|n| format!("narwhal3d/{n}.py"))
                .collect::<Vec<_>>();
            p.extend(
                ["test_rust_history_abi", "test_ui_core_editor"].map(|n| format!("spike/{n}.py")),
            );
            for path in recursive_files(root, "narwhal3d", &config())? {
                if path.ends_with(".py") {
                    p.push(path)
                }
            }
            p
        }
        "history_acceptance_is_native_and_host_replay_is_retained" => vec![
            "native/application_core/tests/data/history30_trace.json".into(),
            "spike/test_rust_history_abi.py".into(),
        ],
        "blend_host_has_no_embedded_numeric_reference" => vec!["spike/test_native_blend.py".into()],
        "reference_decoders_cannot_restore_retired_engines" => {
            // Every reference decoder is retired: svgpath (#413), macro/macro_plan (#417) and
            // calc/coords (#428). The check below holds them deleted; nothing is left to parse.
            Vec::new()
        }
        "width_format_macro_python_engines_are_retired" => FORBIDDEN_ENGINES
            .iter()
            .map(|(n, _)| format!("narwhal3d/{n}.py"))
            .collect(),
        "string_planner_does_not_replay_public_token_builder" => {
            vec!["narwhal3d/macro_plan.py".into()]
        }
        "admission_cannot_return_optional_backend" => [
            "native_document_session",
            "native_history",
            "native_textfield",
            "native_popup",
            "native_transcript",
            "native_pure",
            "undo",
        ]
        .map(|n| format!("narwhal3d/{n}.py"))
        .to_vec(),
        "finished_lane_public_dependencies" => {
            let mut p = vec![
                "scripts/build_linux_native.py".to_string(),
                UI_CORE_CONTRACT.to_string(),
            ];
            p.extend(ui_core_export_sources(root)?);
            p
        }
        "ui_documentation_describes_mandatory_native_policy" => {
            vec!["native/ui_core/README.md".into()]
        }
        "finished_lane_harness_order_and_modes" => vec![
            "run_tests.sh".into(),
            "spike/test_ai_accepted_review_native.py".into(),
        ],
        "required_cores_precede_blender_callers" => vec!["run_tests.sh".into()],
        "retired_public_oracles_are_data_and_rust_only" => Vec::new(),
        // The tessellation source-retirement AST contract inspects exactly one source file.
        "test_contract_earclip_static" => vec!["narwhal3d/tessellate.py".into()],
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
/// Reference decoders retired into Rust tests; none may come back (#413, #417, #428).
const RETIRED_REFERENCE_DECODERS: [&str; 5] = ["svgpath", "calc", "coords", "macro", "macro_plan"];

pub fn check(root: &Path, c: &Value, name: &str, files: &Value) -> Result<Value, String> {
    let mut out = checks::Checks::default();
    let selected: BTreeSet<_> = ["NATIVE_FILES", "TEST_FILES", "LAUNCH_FILES"]
        .iter()
        .flat_map(|k| strings(&c[*k]))
        .collect();
    let required: BTreeSet<_> = strings(&c["REQUIRED"]).into_iter().collect();
    let mut check = |ok, label: &str| out.check(ok, label);
    match name {
        "product_has_no_retired_engine_or_archive_resolver" => {
            for path in inputs(root, name)? {
                let blob = source(root, files, &path)?;
                if PRODUCT_FILES
                    .iter()
                    .any(|n| path == format!("narwhal3d/{n}.py"))
                    || path.starts_with("spike/")
                {
                    let t = tree(root, files, &path)?;
                    check(
                        !nodes(&t).iter().any(|n| {
                            let key = match n["_type"].as_str() {
                                Some("Name") => "id",
                                Some("FunctionDef" | "ClassDef") => "name",
                                Some("Attribute") => "attr",
                                _ => return false,
                            };
                            n[key].as_str().is_some_and(|s| RETIRED.contains(&s))
                        }),
                        &format!("no retired definitions/calls: {path}"),
                    );
                }
                check(
                    runtime_archive_problem(root, blob.as_bytes()).is_none(),
                    &format!("no archive resolver: {path}"),
                );
            }
            let mut paths = Vec::new();
            recurse(root, &root.join("narwhal3d"), &mut paths, false)?;
            check(
                paths.iter().all(|p| {
                    retirement_path_problem(&p.strip_prefix(root).unwrap().to_string_lossy())
                        .is_none()
                }),
                "no live archive paths",
            );
            check(
                !root.join("spike/fixtures/textfield_168212d4.py").exists(),
                "retired textfield reference absent",
            );
        }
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
            check(
                source(root, files, "spike/test_rust_history_abi.py")?
                    .contains("history30_trace.json"),
                "actual host history replay retained",
            );
        }
        "blend_host_has_no_embedded_numeric_reference" => {
            let t = tree(root, files, "spike/test_native_blend.py")?;
            check(
                !nodes(&t).iter().any(|n| {
                    n["_type"] == "FunctionDef"
                        && [
                            "_reference_blend",
                            "_reference_blend_curves",
                            "bernstein_deriv_0",
                            "bernstein_deriv_1",
                            "rand_derivs",
                        ]
                        .contains(&n["name"].as_str().unwrap_or(""))
                }),
                "no numeric blend reference",
            );
        }
        "reference_decoders_cannot_restore_retired_engines" => {
            for n in RETIRED_REFERENCE_DECODERS {
                let p = format!("spike/{n}_reference.py");
                check(
                    !root.join(&p).exists(),
                    &format!("retired reference decoder stays deleted: {p}"),
                );
            }
            let forbidden = [
                "_tokenize",
                "_parse_expr",
                "_parse_atom",
                "_arc_to_cubics",
                "_split_tokens",
                "_classify",
                "_prefixes",
                "_command_action",
                "build_plan",
                "evaluate",
                "parse_scalar",
                "parse_angle",
                "_parse_polar",
                "_bearing_angle",
                "_angle_degrees",
                "_POLAR_RE",
            ];
            for p in inputs(root, name)? {
                let t = tree(root, files, &p)?;
                check(
                    !nodes(&t).iter().any(|n| {
                        ["FunctionDef", "ClassDef"].contains(&n["_type"].as_str().unwrap_or(""))
                            && forbidden.contains(&n["name"].as_str().unwrap_or(""))
                    }),
                    &format!("no retired decoder definitions: {p}"),
                );
                check(
                    !nodes(&t).iter().any(|n| {
                        n["_type"] == "Import"
                            && n["names"].as_array().is_some_and(|a| {
                                a.iter().any(|n| {
                                    ["re", "math", "decimal"]
                                        .contains(&n["name"].as_str().unwrap_or(""))
                                })
                            })
                    }),
                    &format!("no parser imports: {p}"),
                );
                check(
                    runtime_archive_problem(root, source(root, files, &p)?.as_bytes()).is_none(),
                    &format!("no decoder archive: {p}"),
                );
            }
        }
        "width_format_macro_python_engines_are_retired" => {
            for (module, names) in FORBIDDEN_ENGINES {
                let p = format!("narwhal3d/{module}.py");
                let t = tree(root, files, &p)?;
                check(
                    !nodes(&t).iter().any(|n| match n["_type"].as_str() {
                        Some("Name") => names.contains(&n["id"].as_str().unwrap_or("")),
                        Some("FunctionDef") => names.contains(&n["name"].as_str().unwrap_or("")),
                        _ => false,
                    }),
                    &format!("no retired computation: {module}"),
                );
                check(
                    !source(root, files, &p)?.contains("legacy/"),
                    &format!("no archive literal: {module}"),
                );
            }
        }
        "string_planner_does_not_replay_public_token_builder" => {
            let t = tree(root, files, "narwhal3d/macro_plan.py")?;
            check(
                named(&t, "FunctionDef", "_native_macro_plan").is_err(),
                "no alternate macro planner",
            );
            let f = named(&t, "FunctionDef", "plan_macro")?;
            check(
                !nodes(f).iter().any(|n| {
                    n["_type"] == "Name"
                        && ["tokenize", "build_plan", "_native_macro_plan"]
                            .contains(&n["id"].as_str().unwrap_or(""))
                }),
                "string planner does not replay token builder",
            );
            check(
                !t["body"].as_array().unwrap().iter().any(|n| {
                    n["_type"] == "Assign"
                        && n["targets"].as_array().is_some_and(|a| {
                            a.iter().any(|n| {
                                n["_type"] == "Name"
                                    && n["id"]
                                        .as_str()
                                        .unwrap_or("")
                                        .starts_with("NATIVE_MACRO_PLAN_")
                            })
                        })
                }),
                "no retired planner thresholds",
            );
        }
        "admission_cannot_return_optional_backend" => {
            for (module, functions) in [
                ("native_document_session", &["load_library"][..]),
                ("native_history", &["try_create", "_configure"]),
                ("native_textfield", &["library"]),
                ("native_popup", &["library", "model"]),
                ("native_transcript", &["library"]),
                ("native_pure", &["_required_parse_binding"]),
            ] {
                let t = tree(root, files, &format!("narwhal3d/{module}.py"))?;
                for function in functions {
                    let f = named(&t, "FunctionDef", function)?;
                    check(
                        !nodes(f).iter().any(|n| {
                            n["_type"] == "Return"
                                && (n["value"].is_null()
                                    || (n["value"]["_type"] == "Constant"
                                        && n["value"]["value"].is_null()))
                        }),
                        &format!("mandatory native admission: {module}.{function}"),
                    );
                }
            }
            let t = tree(root, files, "narwhal3d/undo.py")?;
            let f = named(
                named(&t, "ClassDef", "UndoStack")?,
                "FunctionDef",
                "__init__",
            )?;
            let a = f["body"]
                .as_array()
                .unwrap()
                .iter()
                .find(|n| {
                    n["_type"] == "Assign"
                        && n["targets"].as_array().is_some_and(|a| {
                            a.iter()
                                .any(|n| n["_type"] == "Attribute" && n["attr"] == "_backend")
                        })
                })
                .ok_or("native backend assignment missing")?;
            let v = &a["value"];
            check(
                v["_type"] == "Call"
                    && v["func"]["_type"] == "Name"
                    && v["func"]["id"] == "_native_backend"
                    && v["args"].as_array().is_some_and(|a| {
                        a.len() == 1 && a[0]["_type"] == "Name" && a[0]["id"] == "limit"
                    })
                    && v["keywords"].as_array().is_some_and(Vec::is_empty),
                "UndoStack requires native backend",
            );
        }
        "finished_lane_public_dependencies" => {
            // The export and required-source lists live in the release contract shared by the
            // Python builder and the Rust release verifiers; the builder must load it.
            let builder = source(root, files, "scripts/build_linux_native.py")?;
            check(
                builder.contains(UI_CORE_CONTRACT),
                "build_linux_native.py loads the shared UI-core release contract",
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
            for p in [
                "launch/check_native.py",
                "spike/test_desktop_native_startup.py",
                "spike/test_numparse_owned.py",
                "spike/test_pure_core_packaging.py",
            ] {
                check(selected.contains(p) && required.contains(p), p)
            }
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
                r#"run "document observer source gate" "$RUN_SCRATCH/compact-tools/debug/observer-gate" --root "$ROOT" --stage-dev --mutations"#,
                r#"run "live document registry mutations" "$PYTHON" -B spike/test_document_registry_model.py --mutations"#,
                r#"run "AI native HTTP physical cancellation + mutations" "$PYTHON" spike/test_ai_http_cancel_native.py --library "$AUTOMATION_LIBRARY" --mutations"#,
                r#"--observer-library "$OBSERVER_DIR/_narwhal_document_observer.so" --observer-receipt "$OBSERVER_DIR/build.json" --mutations"#,
                r#"--observer-receipt "${COMPACT_VERIFY_RECEIPTS[0]}" --compact --large-fixture "$RUN_SCRATCH/compact-observer/large.3dm" --mutations"#,
                r#"--python spike/test_pick_click_local.py -- --mutations"#,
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
            for marker in [
                "for suite in box plan v4 v6 v7 v8; do",
                "for suite in model consumers;",
                "spike/test_desktop_native_startup.py",
                "spike/test_ai_v8_exit.py",
                "spike/test_ai_v9_eviction.py",
                "for close_case in close_review close_request;",
                r#"--case "$close_case" --ui-library "$UI_CORE_LIBRARY" --ui-sha256 "$UI_CORE_SHA256""#,
            ] {
                check(s.contains(marker), marker)
            }
            let end = pos("# End UI core GUI drivers.")?;
            check(
                pos("spike/test_ui_transcript_gui.py --launch")? > end,
                "transcript GUI follows UI drivers",
            );
            check(
                s[end..]
                    .find("scripts/source_tools.sh ui-gate --library")
                    .is_some_and(|i| end + i < pos("for close_case").unwrap_or(0)),
                "UI admission precedes close cases",
            );
            let t = tree(root, files, "spike/test_ai_accepted_review_native.py")?;
            let a = t["body"]
                .as_array()
                .unwrap()
                .iter()
                .find(|n| {
                    n["_type"] == "Assign"
                        && n["targets"]
                            .as_array()
                            .is_some_and(|a| a.iter().any(|n| n["id"] == "TARGET"))
                })
                .ok_or("AI review target missing")?;
            let target = a["value"]["args"][0]["value"]
                .as_str()
                .ok_or("AI review target not a literal")?;
            check(
                s.contains(&format!("AI_REVIEW_TARGET=\"{target}\"")),
                "AI driver actual fixture target",
            );
            check(
                !s.contains("test_ui_transcript_mutations.py")
                    && !s.contains("spike/test_ai_v8_native.py"),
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
        "test_contract_earclip_static" => {
            // Bounded tests-specific contract for narwhal3d/tessellate.py. The full compiler
            // AST is walked, unreachable branches included: retired earclip engine symbols
            // may not appear in Name or FunctionDef position (comments and string constants
            // are not identifier nodes), and the public wrappers stay thin delegations.
            let path = "narwhal3d/tessellate.py";
            let t = tree(root, files, path)?;
            let identifiers: Vec<&str> = nodes(&t)
                .iter()
                .filter_map(|n| match n["_type"].as_str() {
                    Some("Name") => n["id"].as_str(),
                    Some("FunctionDef") => n["name"].as_str(),
                    _ => None,
                })
                .collect();
            for symbol in [
                "_point_in_triangle",
                "_convex_fan",
                "_native_ear_clip",
                "NATIVE_EAR_CLIP_MIN_POINTS",
                "NATIVE_CONCAVE_MIN_POINTS",
            ] {
                check(
                    !identifiers.contains(&symbol),
                    &format!("no retired earclip symbol: {path}: {symbol}"),
                );
            }
            // Every wrapper in the retired Python loop is required; a missing definition is
            // an explicit error, not a silently skipped assertion.
            for name in ["ear_clip", "signed_area", "plane_basis", "project_to_plane"] {
                let body = nodes(named(&t, "FunctionDef", name)?);
                for kind in ["For", "While", "BinOp"] {
                    check(
                        !body.iter().any(|n| n["_type"] == kind),
                        &format!("no {kind} in {name}: {path}"),
                    );
                }
            }
        }
        _ => return Err(format!("unknown native policy case: {name}")),
    }
    Ok(out.finish())
}
