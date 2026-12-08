//! Snapshot-SDK-only mutations of the observer master lifetime qualifier.
//!
//! `qualify_lifetime.py --sdk-source snapshot` binds the lifetime proof to the snapshot
//! host. Each mutant below replaces the selected SDK with `'stock'` at one binding site.
//! With `--sdk-source stock` every replacement is the identity, so the stock lifetime
//! gate cannot observe any of them; only a run against the pinned snapshot SDK can.
//! Every mutant must be refused at its own site and must neither issue nor stage a
//! proof. The unmutated control is the snapshot lifetime qualification that run_tests.sh
//! runs next on the same ordinary pair; M3/M4 additionally require the full GREEN/RED
//! qualification phase to have completed before their refusal.
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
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
        anchor: "observer_directory=a.library.parent, core_path=a.core, sdk_source=a.sdk_source)",
        replacement: "observer_directory=a.library.parent, core_path=a.core, sdk_source='stock')",
        refusal: "ValueError: observer dependency/host pair is not qualified",
        site: 0,
    },
    Mutant {
        label: "host-binding-stock",
        anchor: "staging.selected_host('linux-x86_64', a.sdk_source)",
        replacement: "staging.selected_host('linux-x86_64', 'stock')",
        refusal: "RuntimeError: observer pair was not qualified against the selected SDK host",
        site: 0,
    },
    Mutant {
        label: "proof-host-stock",
        anchor: "host_sha256=record['host']['sha256']",
        replacement: "host_sha256=staging.selected_host('linux-x86_64', 'stock')",
        refusal: "RuntimeError: production-native unexpected result 1",
        site: 1,
    },
    Mutant {
        label: "stage-stock",
        anchor: "observer_directory=pair,core_path=a.core,sdk_source=a.sdk_source)",
        replacement: "observer_directory=pair,core_path=a.core,sdk_source='stock')",
        refusal: "ValueError: observer dependency/host pair is not qualified",
        site: 2,
    },
];

fn digest(path: &Path) -> String {
    format!(
        "{:x}",
        Sha256::digest(fs::read(path).expect("read pinned input"))
    )
}

/// Hashes of every file in the staged pair directory plus the explicit inputs.
fn fingerprint(paths: &[PathBuf], staged: &Path) -> Vec<(PathBuf, String)> {
    let mut files: Vec<PathBuf> = paths.to_vec();
    let mut entries: Vec<PathBuf> = fs::read_dir(staged)
        .expect("staged observer directory")
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    files.extend(entries);
    files.iter().map(|p| (p.clone(), digest(p))).collect()
}

fn value<'a>(args: &'a [String], flag: &str) -> &'a str {
    let at = args
        .iter()
        .position(|a| a == flag)
        .unwrap_or_else(|| panic!("qualifier argument {flag} required"));
    &args[at + 1]
}

struct Removed(PathBuf);
impl Drop for Removed {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let split = args.iter().position(|a| a == "--").expect(
        "lifetime_sdk_mutations APP PYTHON OUTPUT -- <qualify_lifetime.py arguments without --output>",
    );
    assert_eq!(split, 3, "APP PYTHON OUTPUT precede --");
    if !cfg!(target_os = "linux") {
        panic!("Linux lifetime qualification only");
    }
    let (app, python, output) = (PathBuf::from(&args[0]), &args[1], PathBuf::from(&args[2]));
    let qualifier: Vec<String> = args[split + 1..].to_vec();
    // Every mutant is the identity on the stock path: refuse to run anywhere else.
    assert!(
        qualifier
            .windows(2)
            .any(|w| w[0] == "--sdk-source" && w[1] == "snapshot"),
        "these mutants are observable only with --sdk-source snapshot"
    );
    assert!(
        !qualifier
            .iter()
            .any(|a| a == "--output" || a == "--stage-dev"),
        "the harness supplies --output and --stage-dev per mutant"
    );
    fs::create_dir(&output).expect("fresh mutation output directory");
    let native = app.join("native/document_observer");
    let source = fs::read_to_string(native.join("qualify_lifetime.py")).expect("qualifier");
    let receipt = PathBuf::from(value(&qualifier, "--receipt"));
    let library = PathBuf::from(value(&qualifier, "--library"));
    let staged = app.join("artifacts/document-observer/linux-x86_64");
    let pinned = [receipt.clone(), library.clone()];
    let before = fingerprint(&pinned, &staged);
    assert!(
        !fs::read_to_string(&receipt)
            .unwrap()
            .contains("\"master_lifetime\""),
        "mutants must run against the ordinary snapshot pair, before its lifetime proof"
    );
    for mutant in &MUTANTS {
        assert_eq!(
            source.matches(mutant.anchor).count(),
            1,
            "mutation anchor changed: {}",
            mutant.label
        );
        let script = native.join(format!("qualify_lifetime_mutant_{}.py", mutant.label));
        fs::write(
            &script,
            source.replacen(mutant.anchor, mutant.replacement, 1),
        )
        .expect("write disposable mutant");
        let _cleanup = Removed(script.clone());
        let out = output.join(mutant.label);
        let result = Command::new("timeout")
            .args(["--kill-after=5s", "600s", python.as_str(), "-B"])
            .arg(&script)
            .args(&qualifier)
            .arg("--output")
            .arg(&out)
            .arg("--stage-dev")
            .current_dir(&app)
            .output()
            .expect("start bounded mutant qualifier");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        fs::write(output.join(format!("{}.log", mutant.label)), &text).unwrap();
        let mut red = result.status.code() == Some(1)
            && text.contains(mutant.refusal)
            && !text.contains("QUALIFIED_LIFETIME_RECEIPT")
            && !text.contains("STAGED_LIFETIME");
        // Refused at its own site, never earlier for an unrelated reason.
        red &= out.join("control.log").exists() == (mutant.site >= 1);
        red &= out.join("restored-copy.log").exists() == (mutant.site >= 1);
        red &= out.join("results.json").exists() == (mutant.site == 2);
        if mutant.site == 1 {
            let production =
                fs::read_to_string(out.join("production-native.log")).unwrap_or_default();
            red &= production
                .contains("AssertionError: real pinned Linux observer passed lifetime admission");
        }
        assert!(
            red,
            "expected snapshot-only RED for {}:\n{text}",
            mutant.label
        );
        assert_eq!(
            fingerprint(&pinned, &staged),
            before,
            "mutant {} changed the ordinary snapshot pair",
            mutant.label
        );
        println!("{} RED (snapshot SDK only)", mutant.label);
    }
    println!(
        "snapshot-SDK lifetime qualifier mutations: {} RED",
        MUTANTS.len()
    );
}
