use narwhal_source_tools::*;
use serde_json::{json, Value};
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
};
fn main() {
    if let Err(e) = run() {
        eprintln!("SOURCE TOOLS ERROR: {e}");
        std::process::exit(2)
    }
}
fn report(v: Value) -> Result<(), String> {
    println!("{v}");
    if v["ok"] == false {
        std::process::exit(1)
    }
    Ok(())
}
fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("blender-inventory") {
        return blender_inventory::cli(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("linux-native-build") {
        return linux_native_build::cli(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("linux-host-bundle") {
        return linux_host_bundle::cli(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("gate-run") {
        std::process::exit(gate_runner::main(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("document-core") {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .ok_or("source root missing")?
            .to_path_buf();
        if let Err(err) = document_core_artifacts::cli(&root, &args[1..]) {
            eprintln!("document-core failed: {err}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("occt-patches") {
        // occt-patches check --source <occt-src> | apply --source <writable build copy>
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let (mode, source) = match (
            args.get(1).map(String::as_str),
            args.get(2).map(String::as_str),
            args.get(3),
        ) {
            (Some(m @ ("check" | "apply")), Some("--source"), Some(s)) if args.len() == 4 => {
                (m, PathBuf::from(s))
            }
            _ => return Err("usage: occt-patches check|apply --source <dir>".into()),
        };
        let patches = occt_patches::load_pinned(&root)?;
        let scratch = std::env::temp_dir().join(format!("nw-occt-patches-{}", std::process::id()));
        let result = if mode == "check" {
            occt_patches::check_applies(&source, &patches, &scratch)
        } else {
            let r = occt_patches::apply_in_place(&source, &patches, &scratch);
            let _ = std::fs::remove_dir_all(&scratch);
            r
        };
        match result {
            Ok(n) if mode == "check" => println!("OCCT patch series: {n} patches apply in order"),
            Ok(n) => println!("OCCT patch series: {n} patches applied"),
            Err(e) => {
                eprintln!("OCCT PATCH SERIES FAILED: {e}");
                std::process::exit(1)
            }
        }
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("selection-core") {
        std::process::exit(selection_core::cli_main(&args[1..]));
    }
    // `geometry-inventory ROOT`: the geometry-core required source closure (path -> sha256),
    // the inputs a geometry-core source receipt binds; fails when any input is missing.
    if args.first().map(String::as_str) == Some("geometry-inventory") {
        let [_, root] = &args[..] else {
            return Err("usage: geometry-inventory ROOT".into());
        };
        let inputs = geometry_artifact_receipt::source_inventory(Path::new(root))?;
        println!("{}", json!(inputs));
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("geometry-probe-child") {
        std::process::exit(geometry_probe_child::cli(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("memory-bound") {
        std::process::exit(narwhal_source_tools::memory_bound::cli(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("ui-gate") {
        std::process::exit(ui_gate::main(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("app-gate") {
        if let Err(e) = app_gate::run_cli(&args[1..]) {
            eprintln!("APPLICATION CORE GATE FAILED: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("registry-mutations") {
        if let Err(e) = registry_mutations::run_cli(&args[1..]) {
            eprintln!("REGISTRY MUTATIONS FAILED: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("runtime-libs") {
        std::process::exit(runtime_libs::main(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("pdf-renderer") {
        std::process::exit(pdf_renderer_fetch::main(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("bundle-deps") {
        std::process::exit(bundle_deps::main(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("linux-release") {
        std::process::exit(linux_assemble::main(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("observer-stage") {
        std::process::exit(observer_stage::observer_stage_main(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("windows-release") {
        std::process::exit(windows_assemble::main(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("macos-release") {
        std::process::exit(narwhal_source_tools::macos_release::main(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("json-check") {
        std::process::exit(narwhal_source_tools::strict_json::check_files_cli(
            &args[1..],
        ));
    }
    if args.first().map(String::as_str) == Some("fetch-locked") {
        std::process::exit(fetch_locked::main(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("pure-gate") {
        let mut crate_path = "native/pure_core".to_string();
        let mut as_json = false;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--crate" => {
                    i += 1;
                    crate_path = args.get(i).ok_or("crate argument missing")?.clone()
                }
                "--json" => as_json = true,
                x => return Err(format!("unknown pure-core gate argument: {x}")),
            }
            i += 1;
        }
        let root = pure_gate::project_root();
        let request =
            json!({"op":"pure_gate","root":root,"crate":root.join(crate_path),"action":"run"});
        match dispatch(&request) {
            Ok(v) => {
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&v).unwrap())
                } else {
                    println!(
                        "pure-core source gate: OK (crate {})",
                        v["crate"].as_str().unwrap_or("")
                    );
                    println!(
                        "{} Rust-supervised qualification steps",
                        v["steps"].as_object().map_or(0, |m| m.len())
                    );
                }
            }
            Err(e) => {
                if as_json {
                    println!(
                        "{}",
                        json!({"gate":"pure-core-source","ok":false,"error":e})
                    )
                } else {
                    eprintln!("pure-core source gate FAILED:\n{e}")
                }
                std::process::exit(1)
            }
        }
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("rpc") {
        let mut input = Vec::new();
        io::stdin()
            .take(128 * 1024 * 1024 + 1)
            .read_to_end(&mut input)
            .map_err(|e| e.to_string())?;
        if input.len() > 128 * 1024 * 1024 {
            return Err("source-tools request limit exceeded".into());
        }
        let q: Value = serde_json::from_slice(&input).map_err(|e| e.to_string())?;
        let reply = match dispatch(&q) {
            Ok(v) => json!({"ok":true,"value":v}),
            Err(e) => json!({"ok":false,"error":e}),
        };
        println!("{reply}");
        return Ok(());
    }
    let mut root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .ok_or("source root missing")?
        .to_path_buf();
    let mut reference = None;
    let mut root_only = false;
    let mut timestamp = None;
    let mut message = "Initial public release of Narwhal 3D".to_string();
    let mut list = false;
    let mut self_check = false;
    let command = args.first().map(String::as_str).unwrap_or("list");
    let mut i = 1;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--root" => {
                i += 1;
                root = PathBuf::from(args.get(i).ok_or("root argument missing")?)
            }
            "--git-ref" => {
                i += 1;
                reference = Some(args.get(i).ok_or("ref argument missing")?.clone())
            }
            "--require-root-commit" => root_only = true,
            "--list" => list = true,
            "--self-check" => self_check = true,
            "--timestamp" => {
                i += 1;
                timestamp = Some(
                    args.get(i)
                        .ok_or("timestamp missing")?
                        .parse::<i64>()
                        .map_err(|_| "invalid timestamp")?,
                )
            }
            "--message" => {
                i += 1;
                message = args.get(i).ok_or("message missing")?.clone()
            }
            x => return Err(format!("unknown argument: {x}")),
        }
        i += 1
    }
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let c = config();
    match command {
        "test" => {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let target = exe
                .parent()
                .and_then(|p| p.parent())
                .ok_or("test target missing")?;
            let status = std::process::Command::new("cargo")
                .args([
                    "+1.95.0",
                    "test",
                    "--release",
                    "--locked",
                    "--offline",
                    "-j",
                    "2",
                    "--manifest-path",
                ])
                .arg(root.join("native/source_tools/Cargo.toml"))
                .args(lean_test_selection(
                    &root,
                    std::env::var("NW_SOURCE_TOOLS_TESTS").ok(),
                )?)
                // A separate target: rebuilding the binary in place would replace the
                // executable other gate groups are running from this same cache.
                .arg("--target-dir")
                .arg(target.join("contracts"))
                .current_dir(&root)
                .status()
                .map_err(|e| e.to_string())?;
            if !status.success() {
                return Err("source-tools Rust contracts failed".into());
            }
        }
        "list" => {
            for p in public_files(&root, &c)? {
                println!("{p}")
            }
        }
        "create" => {
            let paths = public_files(&root, &c)?;
            if list {
                for p in paths {
                    println!("{p}")
                }
            } else {
                let commit = commit_root(
                    &root,
                    &paths,
                    &message,
                    timestamp.ok_or("--timestamp is required")?,
                    &c,
                )?;
                println!(
                    "created {} at {commit} with {} files",
                    c["BRANCH"].as_str().unwrap_or(""),
                    paths.len()
                );
            }
        }
        "python-retirement" => {
            let v = python_retirement::check(&root)?;
            for p in v["problems"].as_array().into_iter().flatten() {
                eprintln!("- {}", p.as_str().unwrap_or(""))
            }
            if v["ok"] == true {
                println!("Python retirement ledger: OK {}", v["summary"]);
                return Ok(());
            }
            eprintln!("Python retirement ledger FAILED");
            std::process::exit(1)
        }
        "project" | "completeness" | "self-check" => {
            return report(dispatch(
                &json!({"op":match command{"self-check"=>"self_check",x=>x},"root":root}),
            )?)
        }
        "audit" => {
            if self_check {
                return report(dispatch(&json!({"op":"self_check","root":root}))?);
            }
            if root_only && reference.is_none() {
                return Err("--require-root-commit requires --git-ref".into());
            }
            let entries = if let Some(r) = &reference {
                git_entries(&root, r)?
            } else {
                filesystem_entries(&root)?
            };
            let mut errors = audit_entries(&root, &entries, true, &c);
            if let Some(r) = reference.filter(|_| root_only) {
                if let Some(p) = root_commit_problem(&root, &r)? {
                    errors.insert(0, p)
                }
            }
            if errors.is_empty() {
                println!("PUBLIC TREE AUDIT PASSED: {} file(s)", entries.len())
            } else {
                eprintln!("PUBLIC TREE AUDIT FAILED: {} problem(s)", errors.len());
                for e in errors {
                    eprintln!("- {e}")
                }
                std::process::exit(1)
            }
        }
        _ => return Err(format!("unknown command: {command}")),
    }
    Ok(())
}

/// Release, packaging and platform qualification test binaries: the lean gate profile
/// (`NW_SOURCE_TOOLS_TESTS=lean`) does not run them; the full profile always does.
pub const RELEASE_QUALIFICATION_TESTS: &[&str] = &[
    "linux_release_mutations",
    "pure_packaging_closure",
    "release_pdf_closure",
    "windows_release_mutations",
];

/// The cargo test selection: nothing (every target) for the full profile; for `lean`, the
/// library, the binaries and every integration test except the release qualification ones.
fn lean_test_selection(root: &Path, profile: Option<String>) -> Result<Vec<String>, String> {
    match profile.as_deref() {
        None | Some("") | Some("full") => Ok(Vec::new()),
        Some("lean-build") => {
            let mut args = lean_test_selection(root, Some("lean".into()))?;
            args.push("--no-run".into());
            Ok(args)
        }
        Some(piece) if piece.starts_with("lean:") => {
            let piece = &piece["lean:".len()..];
            if !LEAN_PIECES.contains(&piece) {
                return Err(format!("unknown source-tools lean piece {piece:?}"));
            }
            let lean = lean_test_selection(root, Some("lean".into()))?;
            Ok(lean_piece(&lean, piece))
        }
        Some("lean") => {
            let dir = root.join("native/source_tools/tests");
            let mut names: Vec<String> = std::fs::read_dir(&dir)
                .map_err(|e| format!("{}: {e}", dir.display()))?
                .filter_map(|e| e.ok())
                .filter_map(|e| {
                    let name = e.file_name().into_string().ok()?;
                    name.strip_suffix(".rs").map(str::to_owned)
                })
                .collect();
            names.sort();
            for required in RELEASE_QUALIFICATION_TESTS {
                if !names.iter().any(|n| n == required) {
                    return Err(format!("release qualification test {required} is missing"));
                }
            }
            let mut args = vec!["--lib".to_owned(), "--bins".to_owned()];
            for n in names {
                if !RELEASE_QUALIFICATION_TESTS.contains(&n.as_str()) {
                    args.push("--test".into());
                    args.push(n);
                }
            }
            Ok(args)
        }
        Some(other) => Err(format!("unknown NW_SOURCE_TOOLS_TESTS profile {other:?}")),
    }
}

/// Lean pieces run as separate gate groups after one shared `lean-build` compile,
/// so the slow test binaries run side by side instead of one after another.
/// `rest` takes every selection that no named piece claims.
pub const LEAN_PIECES: &[&str] = &["pure_gate", "mutations", "python_retirement", "rest"];

fn lean_piece(lean: &[String], piece: &str) -> Vec<String> {
    let named = &LEAN_PIECES[..LEAN_PIECES.len() - 1];
    let mut out = Vec::new();
    let mut i = 0;
    while i < lean.len() {
        if lean[i] == "--test" {
            let name = &lean[i + 1];
            let owner = if named.contains(&name.as_str()) {
                name.as_str()
            } else {
                "rest"
            };
            if owner == piece {
                out.push("--test".to_owned());
                out.push(name.clone());
            }
            i += 2;
        } else {
            if piece == "rest" {
                out.push(lean[i].clone());
            }
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod lean_selection_tests {
    use super::*;

    #[test]
    fn lean_excludes_exactly_the_release_qualification_tests() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert!(lean_test_selection(&root, None).unwrap().is_empty());
        assert!(lean_test_selection(&root, Some("full".into()))
            .unwrap()
            .is_empty());
        let lean = lean_test_selection(&root, Some("lean".into())).unwrap();
        assert_eq!(&lean[..2], &["--lib".to_owned(), "--bins".to_owned()]);
        // An independent copy of the reviewed exclusions: a dropped or added one is RED.
        let excluded = [
            "linux_release_mutations",
            "pure_packaging_closure",
            "release_pdf_closure",
            "windows_release_mutations",
        ];
        assert_eq!(RELEASE_QUALIFICATION_TESTS, &excluded[..]);
        for t in excluded {
            assert!(!lean.iter().any(|a| a == t), "{t} must not run in lean");
        }
        let files = std::fs::read_dir(root.join("native/source_tools/tests"))
            .unwrap()
            .count();
        assert_eq!(
            lean.len(),
            2 + 2 * (files - excluded.len()),
            "every other test runs"
        );
        assert!(lean.iter().any(|a| a == "contracts"));
        assert!(lean.iter().any(|a| a == "python_retirement"));
        assert!(lean_test_selection(&root, Some("fast".into())).is_err());
        // The pieces partition the lean selection exactly: nothing dropped, nothing twice.
        let build = lean_test_selection(&root, Some("lean-build".into())).unwrap();
        assert_eq!(build.last().map(String::as_str), Some("--no-run"));
        assert_eq!(&build[..build.len() - 1], &lean[..]);
        let mut seen: Vec<String> = Vec::new();
        for piece in ["pure_gate", "mutations", "python_retirement", "rest"] {
            let sel = lean_test_selection(&root, Some(format!("lean:{piece}"))).unwrap();
            assert!(!sel.is_empty(), "{piece} selects nothing");
            if piece != "rest" {
                assert_eq!(sel, vec!["--test".to_owned(), piece.to_owned()]);
            }
            for a in sel.into_iter().filter(|a| a != "--test") {
                assert!(!seen.contains(&a), "{a} selected twice");
                seen.push(a);
            }
        }
        let mut want: Vec<String> = lean.iter().filter(|a| *a != "--test").cloned().collect();
        want.sort();
        seen.sort();
        assert_eq!(seen, want, "pieces must cover the lean selection");
        assert!(lean_test_selection(&root, Some("lean:other".into())).is_err());
    }
}
