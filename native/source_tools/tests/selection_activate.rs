//! Activation of verified selection-core libraries: backups, atomic replacement,
//! rollback and the load check.
//!
//! Replaces the activation half of `native/selection_core/qualify_snap_activation.py`.
//! Every case runs in a scratch checkout with stand-in library bytes; the load check
//! compiles the real crate.

use narwhal_source_tools::{
    selection_activate::{activate_with, check_clipping, Step},
    selection_core::{sha256_file, write_staging_with_inspector, PLATFORMS},
};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

const PACKAGED_SO: &str = "narwhal3d/native/libnarwhal_selection_core.so";
const PACKAGED_DLL: &str = "narwhal3d/native/narwhal_selection_core.dll";
const BUILT_SO: &str =
    "native/selection_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_selection_core.so";
const BUILT_DLL: &str =
    "native/selection_core/target/x86_64-pc-windows-gnu/release/narwhal_selection_core.dll";
const ALL: [&str; 4] = [PACKAGED_SO, PACKAGED_DLL, BUILT_SO, BUILT_DLL];

fn crate_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../selection_core")
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let target = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy_tree(&path, &target);
        } else {
            fs::copy(&path, &target).unwrap();
        }
    }
}

/// Only identity and hash matter here; `selection_core.rs` covers the real inspectors.
fn inspect(path: &Path, platform: &str) -> Result<Value, String> {
    let name = path.file_name().unwrap().to_str().unwrap();
    Ok(json!({
        "platform": platform,
        "path": format!("{platform}/{name}"),
        "size": fs::metadata(path).unwrap().len(),
        "sha256": sha256_file(path)?,
    }))
}

/// A scratch checkout with staged artifacts and two of the four libraries installed.
struct Checkout(PathBuf);

impl Checkout {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "narwhal-activate-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let checkout = Self(root);
        let source = checkout.0.join("native/selection_core");
        copy_tree(&crate_dir().join("src"), &source.join("src"));
        copy_tree(&crate_dir().join(".cargo"), &source.join(".cargo"));
        for file in ["Cargo.lock", "Cargo.toml", "rust-toolchain.toml"] {
            fs::copy(crate_dir().join(file), source.join(file)).unwrap();
        }
        let binaries = PLATFORMS
            .iter()
            .map(|spec| {
                let path = checkout.0.join(spec.filename);
                fs::write(&path, format!("new {}", spec.filename)).unwrap();
                (spec.name.to_owned(), path)
            })
            .collect();
        fs::create_dir(checkout.artifacts()).unwrap();
        write_staging_with_inspector(&source, &checkout.artifacts(), &binaries, 0, inspect)
            .unwrap();
        checkout.put(PACKAGED_SO, "old packaged so");
        checkout.put(BUILT_DLL, "old built dll");
        checkout
    }

    fn artifacts(&self) -> PathBuf {
        self.0.join("staged")
    }

    fn put(&self, relative: &str, text: &str) {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, relative: &str) -> Option<String> {
        fs::read_to_string(self.0.join(relative)).ok()
    }

    fn libraries(&self) -> [Option<String>; 4] {
        ALL.map(|path| self.read(path))
    }

    fn activate(
        &self,
        observe: impl FnMut(Step, &Path) -> Result<(), String>,
    ) -> Result<Value, String> {
        activate_with(&self.0, &self.artifacts(), inspect, observe)
    }

    /// The receipt of the only activation in this checkout.
    fn receipt(&self) -> Value {
        let directories: Vec<_> = fs::read_dir(self.0.join("native/selection_core/target"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.join("receipt.json").is_file())
            .collect();
        assert_eq!(directories.len(), 1);
        let text = fs::read_to_string(directories[0].join("receipt.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn assert_no_leftovers(&self) {
        for path in ALL {
            let directory = self.0.join(path);
            for entry in fs::read_dir(directory.parent().unwrap()).unwrap() {
                let name = entry.unwrap().file_name();
                assert!(!name.to_str().unwrap().starts_with('.'), "{name:?}");
            }
        }
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn old() -> [Option<String>; 4] {
    [
        Some("old packaged so".into()),
        None,
        None,
        Some("old built dll".into()),
    ]
}

fn new() -> [Option<String>; 4] {
    let so = || Some("new libnarwhal_selection_core.so".into());
    let dll = || Some("new narwhal_selection_core.dll".into());
    [so(), dll(), so(), dll()]
}

#[test]
fn all_four_libraries_are_replaced_after_every_backup_exists() {
    let checkout = Checkout::new();
    let mut steps = Vec::new();
    let receipt = checkout
        .activate(|step, path| {
            if steps.is_empty() {
                // Nothing has changed yet, and both old libraries are already saved.
                assert_eq!(checkout.libraries(), old());
                let target = checkout.0.join("native/selection_core/target");
                let mut saved: Vec<_> = fs::read_dir(target)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .filter(|path| {
                        let name = path.file_name().unwrap().to_str().unwrap();
                        path.is_dir() && name.starts_with("selection-activation-")
                    })
                    .flat_map(|directory| fs::read_dir(directory).unwrap())
                    .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
                    .collect();
                saved.sort();
                assert_eq!(saved, ["old built dll", "old packaged so"]);
            }
            steps.push((step, path.to_owned()));
            Ok(())
        })
        .unwrap();
    assert_eq!(checkout.libraries(), new());
    checkout.assert_no_leftovers();
    let expected: Vec<_> = [Step::BeforeReplace, Step::Installed]
        .into_iter()
        .flat_map(|step| ALL.map(|path| (step, checkout.0.join(path))))
        .collect();
    assert_eq!(steps, expected);

    assert_eq!(receipt, checkout.receipt());
    assert_eq!(receipt["status"], "passed");
    let installed = receipt["installed"].as_array().unwrap();
    assert_eq!(installed.len(), 4);
    let backup = installed[0]["backup"].as_str().unwrap();
    assert_eq!(fs::read_to_string(backup).unwrap(), "old packaged so");
    assert_eq!(installed[1]["backup"], Value::Null);
}

#[test]
fn unverified_artifacts_never_reach_a_library() {
    let never = |step, path: &Path| panic!("{step:?} {}", path.display());
    let flipped = Checkout::new();
    let library = flipped
        .artifacts()
        .join("linux-x86_64/libnarwhal_selection_core.so");
    fs::write(library, "nEw libnarwhal_selection_core.so").unwrap();
    let error = flipped.activate(never).unwrap_err();
    assert!(error.contains("hash differs"), "{error}");
    assert_eq!(flipped.libraries(), old());

    let drifted = Checkout::new();
    drifted.put("native/selection_core/src/extra.rs", "// newer source\n");
    let error = drifted.activate(never).unwrap_err();
    assert!(error.contains("source inventory differs"), "{error}");
    assert_eq!(drifted.libraries(), old());
}

#[test]
fn an_artifact_that_changes_after_verification_is_not_installed() {
    let checkout = Checkout::new();
    let error = checkout
        .activate(|step, path| {
            if step == Step::BeforeReplace && path.ends_with(BUILT_SO) {
                checkout.put("staged/linux-x86_64/libnarwhal_selection_core.so", "later");
            }
            assert_ne!(step, Step::Installed);
            Ok(())
        })
        .unwrap_err();
    assert!(error.contains("copied bytes differ"), "{error}");
    assert_eq!(checkout.libraries(), old());
    checkout.assert_no_leftovers();
}

#[test]
fn a_failed_load_check_restores_every_library() {
    let checkout = Checkout::new();
    let error = checkout
        .activate(|step, path| {
            if step == Step::Installed && path.ends_with(PACKAGED_SO) {
                assert_eq!(checkout.libraries(), new());
                return Err("wrong answer".into());
            }
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error, "wrong answer");
    assert_eq!(checkout.libraries(), old());
    checkout.assert_no_leftovers();
    let receipt = checkout.receipt();
    assert_eq!(receipt["status"], "failed");
    assert_eq!(receipt["error"], "wrong answer");
    let rollback = receipt["rollback"].as_array().unwrap();
    assert_eq!(rollback.len(), 4);
    assert!(rollback.iter().all(|item| item["outcome"] == "restored"));
}

#[test]
fn rollback_leaves_a_library_that_something_else_changed() {
    let checkout = Checkout::new();
    let error = checkout
        .activate(|step, path| {
            if step == Step::Installed && path.ends_with(PACKAGED_SO) {
                checkout.put(PACKAGED_SO, "someone else's build");
                return Err("wrong answer".into());
            }
            Ok(())
        })
        .unwrap_err();
    assert!(
        error.contains(PACKAGED_SO.rsplit('/').next().unwrap())
            && error.contains("destination changed externally"),
        "{error}"
    );
    let mut expected = old();
    expected[0] = Some("someone else's build".into());
    assert_eq!(checkout.libraries(), expected);
}

#[test]
fn a_library_that_changes_after_its_backup_is_not_overwritten() {
    let checkout = Checkout::new();
    let error = checkout
        .activate(|step, path| {
            if step == Step::BeforeReplace && path.ends_with(BUILT_DLL) {
                checkout.put(BUILT_DLL, "built meanwhile");
            }
            Ok(())
        })
        .unwrap_err();
    assert!(error.contains("activation path changed"), "{error}");
    let mut expected = old();
    expected[3] = Some("built meanwhile".into());
    assert_eq!(checkout.libraries(), expected);
}

#[test]
fn changes_during_the_load_check_fail_the_activation() {
    let library = Checkout::new();
    let error = library
        .activate(|step, path| {
            if step == Step::Installed && path.ends_with(BUILT_SO) {
                library.put(BUILT_SO, "built meanwhile");
            }
            Ok(())
        })
        .unwrap_err();
    assert!(error.contains("installed library changed"), "{error}");
    let mut expected = old();
    expected[2] = Some("built meanwhile".into());
    assert_eq!(library.libraries(), expected);

    let source = Checkout::new();
    let error = source
        .activate(|step, _| {
            if step == Step::Installed {
                source.put("native/selection_core/src/extra.rs", "// newer source\n");
            }
            Ok(())
        })
        .unwrap_err();
    assert!(error.contains("source inventory differs"), "{error}");
    assert_eq!(source.libraries(), old());
}

#[test]
fn a_second_activation_is_refused_while_one_runs() {
    let checkout = Checkout::new();
    let mut second = None;
    checkout
        .activate(|_, _| {
            second.get_or_insert_with(|| checkout.activate(|_, _| Ok(())));
            Ok(())
        })
        .unwrap();
    let error = second.unwrap().unwrap_err();
    assert!(error.contains("another activation is running"), "{error}");
    assert_eq!(checkout.libraries(), new());
}

#[test]
fn a_directory_in_place_of_a_library_is_refused() {
    let checkout = Checkout::new();
    fs::create_dir_all(checkout.0.join(BUILT_SO)).unwrap();
    let error = checkout.activate(|_, _| Ok(())).unwrap_err();
    assert!(error.contains("not a regular file"), "{error}");
    assert_eq!(checkout.libraries(), old());
}

#[cfg(unix)]
#[test]
fn symlinked_libraries_and_directories_are_refused() {
    use std::os::unix::fs::symlink;

    let file = Checkout::new();
    file.put("elsewhere/library", "not ours");
    symlink(file.0.join("elsewhere/library"), file.0.join(PACKAGED_DLL)).unwrap();
    let error = file.activate(|_, _| Ok(())).unwrap_err();
    assert!(error.contains("refusing symlink"), "{error}");
    assert_eq!(file.read("elsewhere/library").unwrap(), "not ours");
    assert_eq!(file.read(PACKAGED_SO), old()[0]);

    let directory = Checkout::new();
    directory.put("elsewhere/keep", "not ours");
    let release = directory.0.join(BUILT_SO);
    fs::create_dir_all(release.parent().unwrap().parent().unwrap()).unwrap();
    symlink(directory.0.join("elsewhere"), release.parent().unwrap()).unwrap();
    let error = directory.activate(|_, _| Ok(())).unwrap_err();
    assert!(error.contains("refusing symlink"), "{error}");
    let count = fs::read_dir(directory.0.join("elsewhere")).unwrap().count();
    assert_eq!(count, 1);
}

#[cfg(unix)]
#[test]
fn an_installed_library_keeps_the_artifact_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let checkout = Checkout::new();
    let library = checkout
        .artifacts()
        .join("linux-x86_64/libnarwhal_selection_core.so");
    fs::set_permissions(library, fs::Permissions::from_mode(0o755)).unwrap();
    checkout.activate(|_, _| Ok(())).unwrap();
    let mode = fs::metadata(checkout.0.join(PACKAGED_SO)).unwrap();
    assert_eq!(mode.permissions().mode() & 0o777, 0o755);
}

/// The crate has no dependencies, so the compiler alone builds a loadable library.
fn compile(source: &Path, output: &Path) {
    let status = Command::new("rustc")
        .args(["+1.95.0", "--edition", "2021", "--crate-type", "cdylib"])
        .args(["--cap-lints", "allow", "-o"])
        .arg(output)
        .arg(source)
        .status()
        .unwrap();
    assert!(status.success(), "{}", source.display());
}

#[test]
fn the_load_check_accepts_the_real_library_and_names_a_wrong_answer() {
    let checkout = Checkout::new();
    let source = checkout.0.join("native/selection_core/src");
    let good = checkout.0.join("good.library");
    compile(&source.join("lib.rs"), &good);
    check_clipping(&good).unwrap();

    // The same library without its perspective correction.
    let clip = source.join("snap_clip.rs");
    let text = fs::read_to_string(&clip).unwrap();
    let correct = "screen_t * wa / ((1.0 - screen_t) * wb + screen_t * wa)";
    assert_eq!(text.matches(correct).count(), 1);
    fs::write(&clip, text.replace(correct, "screen_t")).unwrap();
    let wrong = checkout.0.join("wrong.library");
    compile(&source.join("lib.rs"), &wrong);
    let error = check_clipping(&wrong).unwrap_err();
    assert!(error.contains("wrong.library answers"), "{error}");

    let missing = check_clipping(&checkout.0.join("missing.library")).unwrap_err();
    assert!(missing.contains("cannot load"), "{missing}");
}
