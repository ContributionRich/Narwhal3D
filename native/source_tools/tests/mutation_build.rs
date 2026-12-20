//! Shared mutation-only invalidation. Dependencies remain warm, package outputs do not.
use std::{path::Path, process::Command};

pub fn invalidate(crate_: &Path, target: &Path) {
    let output = Command::new("cargo")
        .args([
            "+1.95.0",
            "clean",
            "--offline",
            "--locked",
            "--profile",
            "mutation",
            "-p",
            "narwhal-source-tools",
            "--manifest-path",
        ])
        .arg(crate_.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(target)
        .env("RUSTFLAGS", "-Awarnings")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "package invalidation failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn backdated_pristine_mutant_and_restoration_compile_actual_source() {
    use std::{
        fs,
        time::{Duration, SystemTime},
    };
    let root = std::env::temp_dir().join(format!("mutation-build-proof-{}", std::process::id()));
    assert!(!root.exists());
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), "[package]\nname='narwhal-source-tools'\nversion='0.0.0'\nedition='2021'\n[profile.mutation]\ninherits='dev'\nopt-level=0\ndebug=0\nincremental=true\n").unwrap();
    fs::write(root.join("src/lib.rs"), "").unwrap();
    assert!(Command::new("cargo")
        .args([
            "+1.95.0",
            "generate-lockfile",
            "--offline",
            "--manifest-path"
        ])
        .arg(root.join("Cargo.toml"))
        .status()
        .unwrap()
        .success());
    let target = root.join("target");
    for (phase, value, expected) in [
        ("baseline", 1, true),
        ("mutant", 0, false),
        ("restored", 1, true),
    ] {
        let file = root.join("src/lib.rs");
        fs::write(
            &file,
            format!("#[test] fn producer() {{ assert_eq!({value}, 1); }}"),
        )
        .unwrap();
        // Deliberately older than every artifact: timestamp-based freshness alone is unsafe.
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_times(
                fs::FileTimes::new().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1)),
            )
            .unwrap();
        invalidate(&root, &target);
        let output = Command::new("cargo")
            .args([
                "+1.95.0",
                "test",
                "--offline",
                "--profile",
                "mutation",
                "--manifest-path",
            ])
            .arg(root.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .env("RUSTFLAGS", "-Awarnings")
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            text.contains("Compiling narwhal-source-tools"),
            "missing actual rebuild {phase}: {text}"
        );
        assert_eq!(
            output.status.success(),
            expected,
            "stale artifact substitution {phase}: {text}"
        );
        assert!(
            text.contains(if expected {
                "1 passed; 0 failed"
            } else {
                "0 passed; 1 failed"
            }),
            "wrong producer verdict {phase}: {text}"
        );
        println!("backdated {phase}: actual compilation, expected verdict {expected}");
    }
    fs::remove_dir_all(root).unwrap();
}

// Keep repository-relative include paths intact without copying unrelated payloads.
pub const COMPILE_INPUTS: &[&str] = &[
    "packaging/linux-x86_64.lock.json",
    "packaging/linux-x86_64-snapshot-sdk.json",
    "blender_patches/narwhal3d_window_icons.json",
    "scripts/bootstrap_dev_linux.sh",
    "rhino3dm_patches/build_rhino3dm.sh",
    // Path dependency of this crate.
    "native/platform_host/Cargo.toml",
    "native/platform_host/src/lib.rs",
    "native/platform_host/src/instance.rs",
];

pub fn copy_compile_inputs(original: &Path, scratch: &Path) {
    let root = original.parent().unwrap().parent().unwrap();
    for relative in COMPILE_INPUTS {
        let source = root.join(relative);
        let destination = scratch.join(relative);
        // Reject symlinks in every component, not just at the leaf.
        let mut component = root.to_path_buf();
        for part in Path::new(relative).components() {
            assert!(matches!(part, std::path::Component::Normal(_)));
            component.push(part);
            assert!(
                !component.is_symlink(),
                "compile input symlink: {component:?}"
            );
        }
        assert!(source.is_file(), "missing compile input: {source:?}");
        std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
        assert!(
            !destination.exists(),
            "do not overwrite mutation input: {destination:?}"
        );
        std::fs::copy(source, destination).unwrap();
    }
    assert_compile_inputs(original, scratch);
}

pub fn assert_compile_inputs(original: &Path, scratch: &Path) {
    let root = original.parent().unwrap().parent().unwrap();
    for relative in COMPILE_INPUTS {
        assert!(
            scratch.join(relative).is_file(),
            "missing copied compile input: {relative}"
        );
        assert_eq!(
            std::fs::read(scratch.join(relative)).unwrap(),
            std::fs::read(root.join(relative)).unwrap(),
            "compile input differs: {relative}"
        );
    }
}
