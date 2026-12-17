//! Snapshot-SDK-only mutations of the observer master lifetime qualifier.
//!
//! `observer-qualify-lifetime --sdk-source snapshot` binds the lifetime proof to the snapshot
//! host. Each mutant below replaces the selected SDK with `"stock"` at one binding site in
//! `native/document_observer/tests/src/lifetime.rs`, builds an isolated mutant binary, and
//! executes it against the disposable snapshot-SDK application copy.
//! With `--sdk-source stock` every replacement is the identity, so the stock lifetime
//! gate cannot observe any of them; only a run against the pinned snapshot SDK can.
//! Every mutant must be refused at its own site and must neither issue nor stage a
//! proof. The unmutated control is the snapshot lifetime qualification that run_tests.sh
//! runs next on the same ordinary pair; M3/M4 additionally require the full GREEN/RED
//! qualification phase to have completed before their refusal.

use compact_observer_check::staging::sha256_file;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

struct Mutant {
    label: &'static str,
    anchor: &'static str,
    replacement: &'static str,
    refusal: &'static str,
    /// Refusal site: 0 before any lifetime run, 1 at the production phase after the
    /// observed GREEN/RED phase, 2 at staging after every run completed.
    site: u8,
}

const MUTANTS: [Mutant; 4] = [
    Mutant {
        label: "validate-stock",
        anchor: "staging::validate(\n        &root,\n        core_parent,\n        \"linux-x86_64\",\n        Some(lib_parent),\n        Some(&args.core),\n        &args.sdk_source,\n    )?;",
        replacement: "staging::validate(\n        &root,\n        core_parent,\n        \"linux-x86_64\",\n        Some(lib_parent),\n        Some(&args.core),\n        \"stock\",\n    )?;",
        refusal: "observer dependency/host pair is not qualified",
        site: 0,
    },
    Mutant {
        label: "host-binding-stock",
        anchor: "let expected_host = staging::selected_host(\"linux-x86_64\", &args.sdk_source)?;",
        replacement: "let expected_host = staging::selected_host(\"linux-x86_64\", \"stock\")?;",
        refusal: "observer pair was not qualified against the selected SDK host",
        site: 0,
    },
    Mutant {
        label: "proof-host-stock",
        anchor: "let proof_host_sha256 = record_host_sha.clone();",
        replacement: "let proof_host_sha256 = staging::selected_host(\"linux-x86_64\", \"stock\")?.to_string();",
        refusal: "production-native unexpected result 1",
        site: 1,
    },
    Mutant {
        label: "stage-stock",
        anchor: "staging::stage(\n                &root,\n                core_parent,\n                &assembly,\n                \"linux-x86_64\",\n                Some(&pair),\n                Some(&args.core),\n                &args.sdk_source,\n            )?;",
        replacement: "staging::stage(\n                &root,\n                core_parent,\n                &assembly,\n                \"linux-x86_64\",\n                Some(&pair),\n                Some(&args.core),\n                \"stock\",\n            )?;",
        refusal: "observer dependency/host pair is not qualified",
        site: 2,
    },
];

fn fingerprint(paths: &[PathBuf], staged: &Path) -> Result<Vec<(PathBuf, String)>, String> {
    let mut files: Vec<PathBuf> = paths.to_vec();
    let mut entries: Vec<PathBuf> = Vec::new();
    let read_dir = fs::read_dir(staged)
        .map_err(|err| format!("failed to read {}: {err}", staged.display()))?;
    for entry in read_dir {
        let entry = entry.map_err(|err| format!("failed to read dir entry: {err}"))?;
        entries.push(entry.path());
    }
    entries.sort();
    files.extend(entries);
    let mut out = Vec::with_capacity(files.len());
    for p in files {
        let digest = sha256_file(&p)?;
        out.push((p, digest));
    }
    Ok(out)
}

fn value<'a>(args: &'a [String], flag: &str) -> Result<&'a str, String> {
    let at = args
        .iter()
        .position(|a| a == flag)
        .ok_or_else(|| format!("qualifier argument {flag} required"))?;
    args.get(at + 1)
        .map(String::as_str)
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|err| format!("failed to create {}: {err}", dst.display()))?;
    let read_dir =
        fs::read_dir(src).map_err(|err| format!("failed to read {}: {err}", src.display()))?;
    for entry in read_dir {
        let entry = entry.map_err(|err| format!("failed to read entry: {err}"))?;
        let name = entry.file_name();
        if name == "target" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if from.is_file() {
            fs::copy(&from, &to).map_err(|err| {
                format!(
                    "failed to copy {} to {}: {err}",
                    from.display(),
                    to.display()
                )
            })?;
        }
    }
    Ok(())
}

/// Rewrites each `path = "../../<crate>"` to `<native>/<crate>` (canonical when it exists).
fn absolute_path_dependencies(cargo_toml: &str, native: &Path) -> String {
    let mut out = String::with_capacity(cargo_toml.len());
    let mut rest = cargo_toml;
    while let Some(at) = rest.find("path = \"../../") {
        let start = at + "path = \"../../".len();
        let Some(end) = rest[start..].find('"') else {
            break;
        };
        let target = native.join(&rest[start..start + end]);
        let target = fs::canonicalize(&target).unwrap_or(target);
        out.push_str(&rest[..at]);
        out.push_str(&format!(
            "path = \"{}\"",
            target.to_string_lossy().replace('\\', "/")
        ));
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    out
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let split = args.iter().position(|a| a == "--").ok_or_else(|| {
        "lifetime_sdk_mutations APP PYTHON OUTPUT -- <observer-qualify-lifetime arguments without --output>"
            .to_string()
    })?;
    if split != 3 {
        return Err("APP PYTHON OUTPUT precede --".into());
    }
    if !cfg!(target_os = "linux") {
        return Err("Linux lifetime qualification only".into());
    }
    let (app, _python, output) = (PathBuf::from(&args[0]), &args[1], PathBuf::from(&args[2]));
    let qualifier: Vec<String> = args[split + 1..].to_vec();
    if !qualifier
        .windows(2)
        .any(|w| w[0] == "--sdk-source" && w[1] == "snapshot")
    {
        return Err("these mutants are observable only with --sdk-source snapshot".into());
    }
    if qualifier
        .iter()
        .any(|a| a == "--output" || a == "--stage-dev")
    {
        return Err("the harness supplies --output and --stage-dev per mutant".into());
    }
    fs::create_dir(&output)
        .map_err(|err| format!("fresh mutation output directory failed: {err}"))?;

    let crate_dir = app.join("native/document_observer/tests");
    let source = fs::read_to_string(crate_dir.join("src/lifetime.rs"))
        .map_err(|err| format!("failed to read lifetime.rs: {err}"))?;
    let receipt = PathBuf::from(value(&qualifier, "--receipt")?);
    let library = PathBuf::from(value(&qualifier, "--library")?);
    let staged = app.join("artifacts/document-observer/linux-x86_64");
    let pinned = [receipt.clone(), library.clone()];
    let before = fingerprint(&pinned, &staged)?;
    if fs::read_to_string(&receipt)
        .map_err(|err| format!("failed to read receipt: {err}"))?
        .contains("\"master_lifetime\"")
    {
        return Err(
            "mutants must run against the ordinary snapshot pair, before its lifetime proof".into(),
        );
    }

    let mutant_workspace = output.join("mutant-crate");
    copy_dir_recursive(&crate_dir, &mutant_workspace)?;
    // The copy lives outside native/: every `../../<crate>` path dependency must become absolute.
    let cargo_toml_path = mutant_workspace.join("Cargo.toml");
    let cargo_toml = fs::read_to_string(&cargo_toml_path)
        .map_err(|err| format!("failed to read mutant Cargo.toml: {err}"))?;
    let patched_toml = absolute_path_dependencies(&cargo_toml, &app.join("native"));
    fs::write(&cargo_toml_path, patched_toml)
        .map_err(|err| format!("failed to write mutant Cargo.toml: {err}"))?;
    let mutant_target = output.join("cargo-target");

    for mutant in &MUTANTS {
        if source.matches(mutant.anchor).count() != 1 {
            return Err(format!("mutation anchor changed: {}", mutant.label));
        }
        let mutated_src = source.replacen(mutant.anchor, mutant.replacement, 1);
        fs::write(mutant_workspace.join("src/lifetime.rs"), &mutated_src)
            .map_err(|err| format!("failed to write mutated lifetime.rs: {err}"))?;
        let build = Command::new("cargo")
            .args([
                "+1.95.0",
                "build",
                "--offline",
                "--locked",
                "--jobs",
                "2",
                "--manifest-path",
            ])
            .arg(&cargo_toml_path)
            .arg("--target-dir")
            .arg(&mutant_target)
            .args(["--bin", "observer-qualify-lifetime"])
            .output()
            .map_err(|err| format!("failed to build mutant {}: {err}", mutant.label))?;
        if !build.status.success() {
            return Err(format!(
                "mutant build failed for {}:\n{}",
                mutant.label,
                String::from_utf8_lossy(&build.stderr)
            ));
        }
        let mutant_bin = mutant_target.join("debug/observer-qualify-lifetime");
        let out = output.join(mutant.label);
        let result = Command::new("timeout")
            .args(["--kill-after=5s", "600s"])
            .arg(&mutant_bin)
            .arg("--root")
            .arg(&app)
            .args(&qualifier)
            .arg("--output")
            .arg(&out)
            .arg("--stage-dev")
            .current_dir(&app)
            .output()
            .map_err(|err| format!("start bounded mutant qualifier failed: {err}"))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        fs::write(output.join(format!("{}.log", mutant.label)), &text)
            .map_err(|err| format!("failed to write mutant log: {err}"))?;
        let mut red = result.status.code() == Some(1)
            && text.contains(mutant.refusal)
            && !text.contains("QUALIFIED_LIFETIME_RECEIPT")
            && !text.contains("STAGED_LIFETIME");
        red &= out.join("control.log").exists() == (mutant.site >= 1);
        red &= out.join("restored-copy.log").exists() == (mutant.site >= 1);
        red &= out.join("results.json").exists() == (mutant.site == 2);
        if mutant.site == 1 {
            let production =
                fs::read_to_string(out.join("production-native.log")).unwrap_or_default();
            red &= production
                .contains("AssertionError: real pinned Linux observer passed lifetime admission");
        }
        if !red {
            return Err(format!(
                "expected snapshot-only RED for {}:\n{text}",
                mutant.label
            ));
        }
        if fingerprint(&pinned, &staged)? != before {
            return Err(format!(
                "mutant {} changed the ordinary snapshot pair",
                mutant.label
            ));
        }
        println!("{} RED (snapshot SDK only)", mutant.label);
    }
    println!(
        "snapshot-SDK lifetime qualifier mutations: {} RED",
        MUTANTS.len()
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::absolute_path_dependencies;
    use std::path::Path;

    #[test]
    fn every_relative_path_dependency_becomes_absolute() {
        let toml = "[dependencies]\na = { path = \"../../application_core\" }\n\
                    b = { path = \"../../source_tools\" }\nc = \"1\"\n[[bin]]\npath = \"src/x.rs\"\n";
        let out = absolute_path_dependencies(toml, Path::new("/nonexistent/native"));
        assert!(
            out.contains("path = \"/nonexistent/native/application_core\""),
            "{out}"
        );
        assert!(
            out.contains("path = \"/nonexistent/native/source_tools\""),
            "{out}"
        );
        assert!(!out.contains("../../"), "{out}");
        assert!(
            out.contains("path = \"src/x.rs\"") && out.contains("c = \"1\""),
            "{out}"
        );
    }
}
