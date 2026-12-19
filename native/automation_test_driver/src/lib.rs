#![cfg(target_os = "linux")]
mod additional;
mod catalog;
mod discovery;
mod fixtures;
pub use additional::*;
pub use discovery::*;
pub use fixtures::*;
mod overrides;
pub use overrides::{OVERRIDE_SHA, applied_catalog, apply_variant};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};
/// Host-wide lock `name` in `$NARWHAL_LOCK_DIR` (unset or empty: `/tmp`). The full gate
/// leaves it unset; a worker in another checkout exports a private directory.
pub fn lock_path(name: &str) -> PathBuf {
    std::env::var_os("NARWHAL_LOCK_DIR")
        .filter(|d| !d.is_empty())
        .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from)
        .join(name)
}
pub fn hash(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
pub fn catalog() -> serde_json::Value {
    assert_eq!(
        hash(catalog::DATA.as_bytes()),
        catalog::SHA,
        "catalog drift"
    );
    let v: serde_json::Value = serde_json::from_str(catalog::DATA).unwrap();
    for (s, n) in [("box", 4), ("plan", 18), ("v4", 42)] {
        assert_eq!(v[s].as_array().unwrap().len(), n);
    }
    v
}
// Resolve existing ancestors before interpreting '..': symlink/../ escapes must not
// be normalized lexically. No output directories are created during validation.
pub fn resolve(p: &Path) -> Result<PathBuf, String> {
    use std::path::Component;
    if !p.is_absolute() {
        return Err("absolute path required".into());
    }
    let mut out = PathBuf::from("/");
    for c in p.components() {
        match c {
            Component::RootDir => {}
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(s) => {
                out.push(s);
                if fs::symlink_metadata(&out).is_ok() {
                    out = fs::canonicalize(&out).map_err(|e| e.to_string())?;
                }
            }
            _ => return Err("unsupported path".into()),
        }
    }
    Ok(out)
}
pub fn external(root: &Path, target: &Path) -> Result<PathBuf, String> {
    let t = resolve(target)?;
    let r = fs::canonicalize(root).map_err(|e| e.to_string())?;
    if t.starts_with(r) {
        return Err("target must be outside repository".into());
    }
    Ok(t)
}
pub fn snapshot(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir(dst).map_err(|e| e.to_string())?;
    fn copy(a: &Path, b: &Path) -> Result<(), String> {
        for ent in fs::read_dir(a).map_err(|e| e.to_string())? {
            let ent = ent.map_err(|e| e.to_string())?;
            let ty = ent.file_type().map_err(|e| e.to_string())?;
            let d = b.join(ent.file_name());
            if ty.is_symlink() {
                return Err("snapshot refuses symlinks".into());
            }
            if ty.is_dir() {
                fs::create_dir(&d).map_err(|e| e.to_string())?;
                copy(&ent.path(), &d)?;
            } else if ty.is_file() {
                fs::copy(ent.path(), d).map_err(|e| e.to_string())?;
            } else {
                return Err("nonregular source".into());
            }
        }
        Ok(())
    }
    fs::create_dir(dst.join("src")).map_err(|e| e.to_string())?;
    copy(&src.join("src"), &dst.join("src"))?;
    for n in ["Cargo.toml", "Cargo.lock"] {
        let p = src.join(n);
        if !fs::symlink_metadata(&p)
            .map_err(|e| e.to_string())?
            .is_file()
        {
            return Err("nonregular manifest".into());
        }
        fs::copy(p, dst.join(n)).map_err(|e| e.to_string())?;
    }
    let manifest = fs::read_to_string(dst.join("Cargo.toml")).map_err(|e| e.to_string())?;
    if src.join("build.rs").exists() || manifest.contains("build =") {
        return Err("unsupported build hook/path dependency".into());
    }
    // A sibling crate path dependency (`path = "../x"`) is never mutated: the snapshot
    // refers to its canonical absolute location, which must be a separate crate.
    let manifest = absolute_path_dependencies(&manifest, src)?;
    fs::write(dst.join("Cargo.toml"), manifest).map_err(|e| e.to_string())?;
    Ok(())
}
fn absolute_path_dependencies(manifest: &str, src: &Path) -> Result<String, String> {
    let own = fs::canonicalize(src).map_err(|e| e.to_string())?;
    let mut out = String::with_capacity(manifest.len());
    let mut rest = manifest;
    while let Some(at) = rest.find("path =") {
        let (head, tail) = rest.split_at(at);
        out.push_str(head);
        let after = tail["path =".len()..].trim_start();
        let quoted = after
            .strip_prefix('"')
            .and_then(|v| v.find('"').map(|end| &v[..end]))
            .ok_or("unsupported build hook/path dependency")?;
        let dep = fs::canonicalize(src.join(quoted))
            .map_err(|_| "unsupported build hook/path dependency".to_string())?;
        if dep.starts_with(&own) || !dep.join("Cargo.toml").is_file() {
            return Err("unsupported build hook/path dependency".into());
        }
        let text = dep.to_str().ok_or("unsupported path")?;
        if text.contains('"') || text.contains('\\') {
            return Err("unsupported path".into());
        }
        out.push_str(&format!("path = \"{text}\""));
        let consumed = tail.len() - after.len() + quoted.len() + 2;
        rest = &tail[consumed..];
    }
    out.push_str(rest);
    Ok(out)
}
pub fn source_hash(src: &Path) -> String {
    let mut paths: Vec<_> = fs::read_dir(src.join("src"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|s| s == "rs"))
        .collect();
    paths.sort();
    let mut bytes = Vec::new();
    for p in paths {
        bytes.extend(p.file_name().unwrap().as_encoded_bytes());
        bytes.extend(fs::read(p).unwrap());
    }
    hash(&bytes)
}
/// Complete private snapshot identity, including nested/non-Rust inputs and manifests.
/// Directory entries are included so empty or superseded directories cannot hide drift.
pub fn snapshot_inventory(
    root: &Path,
) -> Result<std::collections::BTreeMap<PathBuf, String>, String> {
    fn walk(
        root: &Path,
        path: &Path,
        out: &mut std::collections::BTreeMap<PathBuf, String>,
    ) -> Result<(), String> {
        let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            return Err("inventory refuses symlinks".into());
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|e| e.to_string())?
            .to_path_buf();
        if meta.is_dir() {
            out.insert(relative, "directory".into());
            for entry in fs::read_dir(path).map_err(|e| e.to_string())? {
                walk(root, &entry.map_err(|e| e.to_string())?.path(), out)?;
            }
        } else if meta.is_file() {
            out.insert(relative, hash(&fs::read(path).map_err(|e| e.to_string())?));
        } else {
            return Err("inventory refuses nonregular inputs".into());
        }
        Ok(())
    }
    let mut out = std::collections::BTreeMap::new();
    walk(root, root, &mut out)?;
    Ok(out)
}

/// Replace the entire owned slot, not just known files. Copies never share source inodes.
pub fn reset_mutation_source(
    baseline: &Path,
    slot: &Path,
    captured: &std::collections::BTreeMap<PathBuf, String>,
) -> Result<(), String> {
    if snapshot_inventory(baseline)? != *captured {
        return Err("captured baseline changed".into());
    }
    if slot == baseline || slot.starts_with(baseline) || baseline.starts_with(slot) {
        return Err("mutation slot overlaps baseline".into());
    }
    match fs::symlink_metadata(slot) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
            fs::remove_dir_all(slot).map_err(|e| e.to_string())?
        }
        Ok(_) => return Err("mutation slot is not a private directory".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.to_string()),
    }
    fs::create_dir(slot).map_err(|e| e.to_string())?;
    for (relative, digest) in captured {
        if relative.as_os_str().is_empty() {
            continue;
        }
        let destination = slot.join(relative);
        if digest == "directory" {
            fs::create_dir_all(destination).map_err(|e| e.to_string())?;
        } else {
            fs::create_dir_all(destination.parent().ok_or("missing parent")?)
                .map_err(|e| e.to_string())?;
            fs::copy(baseline.join(relative), destination).map_err(|e| e.to_string())?;
        }
    }
    if snapshot_inventory(baseline)? != *captured || snapshot_inventory(slot)? != *captured {
        return Err("mutation reset source mismatch".into());
    }
    Ok(())
}

/// Invalidate the actual Cargo package, retaining dependency artifacts. The caller
/// supplies the same bounded execution boundary used for compilation and receipts.
pub fn invalidate_producer(
    crate_: &Path,
    target: &Path,
    package: &str,
    run: impl FnOnce(Vec<String>) -> Result<(i32, String), String>,
) -> Result<(), String> {
    let args = vec![
        "cargo".into(),
        "clean".into(),
        "--locked".into(),
        "--offline".into(),
        "--manifest-path".into(),
        crate_.join("Cargo.toml").display().to_string(),
        "--target-dir".into(),
        target.display().to_string(),
        "--package".into(),
        package.into(),
    ];
    let (code, out) = run(args)?;
    if code != 0 {
        return Err(format!("producer invalidation failed: {out}"));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Killed,
    Survived,
    InfraFailure,
}
/// The CLI uses this same boundary for every failed anchor/build attempt.
pub fn attempt_status(result: &Result<Status, String>) -> Status {
    result.as_ref().copied().unwrap_or(Status::InfraFailure)
}
pub fn positive(out: &str, rust: bool) -> bool {
    if rust {
        out.split("test result: ok. ").skip(1).any(|s| {
            s.split_once(" passed;")
                .and_then(|(n, _)| n.parse::<usize>().ok())
                .is_some_and(|n| n > 0)
        })
    } else {
        out.contains("\nOK") && known_cases(out)
    }
}
fn known_cases(out: &str) -> bool {
    out.lines().any(|s| {
        s.starts_with("Ran ")
            && s.split_whitespace()
                .nth(1)
                .and_then(|n| n.parse::<usize>().ok())
                .is_some_and(|n| n > 0)
    }) && out.contains("test_")
}
pub fn classify(code: i32, out: &str, rust: bool) -> Status {
    if code == 0 {
        return if positive(out, rust) {
            Status::Survived
        } else {
            Status::InfraFailure
        };
    }
    let rust_assertion = code == 101
        && rust
        && out.contains("test result: FAILED")
        && out.contains("panicked at")
        && out.contains("... FAILED");
    let host_assertion = code == 1
        && !rust
        && known_cases(out)
        && out.contains("FAILED (")
        && out.contains("FAIL: test_")
        && out.contains("AssertionError");
    if rust_assertion || host_assertion {
        Status::Killed
    } else {
        Status::InfraFailure
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_points_sibling_path_dependencies_at_their_absolute_crate() {
        let root = std::env::temp_dir().join(format!("nw-snapshot-path-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for c in ["a/src", "b/src"] {
            fs::create_dir_all(root.join(c)).unwrap();
        }
        fs::write(root.join("b/Cargo.toml"), "[package]\nname='b'\n").unwrap();
        fs::write(root.join("a/src/lib.rs"), "").unwrap();
        fs::write(root.join("a/Cargo.lock"), "").unwrap();
        fs::write(
            root.join("a/Cargo.toml"),
            "[dependencies]\nb = { path = \"../b\" }\n",
        )
        .unwrap();
        snapshot(&root.join("a"), &root.join("snap")).unwrap();
        let b = fs::canonicalize(root.join("b")).unwrap();
        assert_eq!(
            fs::read_to_string(root.join("snap/Cargo.toml")).unwrap(),
            format!("[dependencies]\nb = {{ path = \"{}\" }}\n", b.display())
        );
        // A path into the mutated crate itself, or to a non-crate, stays refused.
        for bad in ["\"./src\"", "\"../nowhere\""] {
            fs::write(
                root.join("a/Cargo.toml"),
                format!("[dependencies]\nb = {{ path = {bad} }}\n"),
            )
            .unwrap();
            let _ = fs::remove_dir_all(root.join("snap"));
            assert!(
                snapshot(&root.join("a"), &root.join("snap")).is_err(),
                "{bad}"
            );
        }
        fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn catalog_guard() {
        catalog();
    }
    #[test]
    fn classifier_rejects_compilation_failure() {
        assert_eq!(
            classify(101, "error[E0001]: failed to compile", true),
            Status::InfraFailure
        );
    }
    #[test]
    fn classification() {
        assert_eq!(
            classify(
                101,
                "test x ... FAILED\nx ... FAILED\nthread panicked at x\ntest result: FAILED",
                true
            ),
            Status::Killed
        );
        for (c, s) in [
            (0, "test result: ok. 0 passed;"),
            (124, "panicked at\ntest result: FAILED"),
        ] {
            assert_eq!(classify(c, s, true), Status::InfraFailure);
        }
        assert_eq!(
            classify(
                1,
                "test_x ... FAIL\nFAIL: test_x\nAssertionError\nRan 1 test\nFAILED (failures=1)",
                false
            ),
            Status::Killed
        );
        assert_eq!(
            classify(1, "ImportError\nFAILED (errors=1)", false),
            Status::InfraFailure
        );
    }
    #[test]
    fn paths_and_snapshot() {
        let base =
            std::env::temp_dir().join(format!("automation-driver-test-{}", std::process::id()));
        fs::create_dir_all(base.join("root/src")).unwrap();
        let r = base.join("root");
        std::os::unix::fs::symlink(&r, base.join("link")).unwrap();
        assert!(external(&r, &base.join("link/missing/../output")).is_err());
        fs::write(r.join("Cargo.toml"), "[package]").unwrap();
        fs::write(r.join("Cargo.lock"), "").unwrap();
        fs::write(r.join("src/a.rs"), "original").unwrap();
        fs::write(r.join("hook"), "ignore").unwrap();
        snapshot(&r, &base.join("copy")).unwrap();
        fs::write(base.join("copy/src/a.rs"), "mutant").unwrap();
        assert_eq!(fs::read_to_string(r.join("src/a.rs")).unwrap(), "original");
        assert!(!base.join("copy/hook").exists());
        fs::remove_dir_all(base).unwrap();
    }
}

pub fn scope_args(cap: u64, build: bool, unit: &str) -> Result<Vec<String>, String> {
    if ![1024, 1536].contains(&cap) {
        return Err("unsupported resident cap".into());
    }
    // A cold baseline build compiles the path dependencies (command_core, pure_core)
    // at -j1, which needs several minutes; non-build commands keep the short bound.
    let runtime = if build {
        "RuntimeMaxSec=605s"
    } else {
        "RuntimeMaxSec=175s"
    };
    Ok([
        "--user",
        "--scope",
        "--quiet",
        "--unit",
        unit,
        "-p",
        &format!("MemoryMax={cap}M"),
        "-p",
        "MemorySwapMax=0",
        "-p",
        runtime,
        "-p",
        "TimeoutStopSec=2s",
        "-p",
        "KillMode=control-group",
        "timeout",
        "--signal=TERM",
        "--kill-after=2s",
        if build { "600s" } else { "30s" },
    ]
    .into_iter()
    .map(str::to_owned)
    .collect())
}
pub fn headroom(kib: u64, cap: u64) -> bool {
    [1024, 1536].contains(&cap) && kib >= (4096 + cap) * 1024
}
pub fn output_tail(mut input: impl std::io::Read) -> std::io::Result<Vec<u8>> {
    let mut buf = std::collections::VecDeque::new();
    let mut chunk = [0; 8192];
    loop {
        let n = input.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        for byte in &chunk[..n] {
            if buf.len() == 524288 {
                buf.pop_front();
            }
            buf.push_back(*byte);
        }
    }
    Ok(buf.into_iter().collect())
}
/// Run `command` with stdout/stderr captured in files under `dir`, not pipes, and
/// return its status and the 512 KiB tails (stdout then stderr). Completion is the
/// child's exit: a descendant that outlives it (a scope shim's RuntimeMaxSec timer, a
/// daemonised helper) cannot hold the capture open. MEASURED in gate 38: pipe capture
/// waited for the gate shim's `sleep RuntimeMaxSec` child, so every 50 s mutant build
/// reported exactly 605 s and the driver suites ran for 8+ hours.
pub fn run_captured(
    command: &mut std::process::Command,
    dir: &std::path::Path,
    stem: &str,
) -> std::io::Result<(std::process::ExitStatus, Vec<u8>)> {
    let paths = [
        dir.join(format!("{stem}.stdout")),
        dir.join(format!("{stem}.stderr")),
    ];
    let status = command
        .stdout(std::fs::File::create(&paths[0])?)
        .stderr(std::fs::File::create(&paths[1])?)
        .status()?;
    let mut bytes = Vec::new();
    for path in &paths {
        bytes.extend(output_tail(std::fs::File::open(path)?)?);
        std::fs::remove_file(path)?;
    }
    Ok((status, bytes))
}
#[cfg(test)]
mod resource_tests {
    use super::*;
    #[test]
    fn capture_ends_with_the_child_not_its_lingering_descendants() {
        let dir = std::env::temp_dir().join(format!("atd-capture-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let started = std::time::Instant::now();
        let (status, out) = run_captured(
            std::process::Command::new("sh").args(["-c", "sleep 20 & echo out; echo err >&2"]),
            &dir,
            "c",
        )
        .unwrap();
        assert!(status.success());
        assert_eq!(out, b"out\nerr\n");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "capture waited for a descendant"
        );
        assert!(std::fs::read_dir(&dir).unwrap().next().is_none());
        std::fs::remove_dir(&dir).unwrap();
    }
    #[test]
    fn bounds() {
        for cap in [1024, 1536] {
            let a = scope_args(cap, true, "test-unit").unwrap();
            for expected in [
                format!("MemoryMax={cap}M"),
                "MemorySwapMax=0".into(),
                "RuntimeMaxSec=605s".into(),
                "TimeoutStopSec=2s".into(),
                "KillMode=control-group".into(),
                "600s".into(),
                "--kill-after=2s".into(),
            ] {
                assert!(a.contains(&expected));
            }
            assert!(!headroom((4096 + cap) * 1024 - 1, cap));
            assert!(headroom((4096 + cap) * 1024, cap));
        }
        assert!(scope_args(2048, true, "test").is_err());
        let input = vec![b'x'; 1048576];
        let tail = output_tail(input.as_slice()).unwrap();
        assert_eq!(tail.len(), 524288);
    }
}

#[cfg(test)]
mod campaign_tests {
    use super::*;
    use std::{os::unix::fs::MetadataExt, process::Command, time::SystemTime};

    fn command(args: Vec<String>) -> Result<(i32, String), String> {
        let out = Command::new("timeout")
            .args(["--kill-after=2s", "60s"])
            .args(args)
            .env("CARGO_BUILD_JOBS", "1")
            .output()
            .map_err(|e| e.to_string())?;
        Ok((
            out.status.code().unwrap_or(-1),
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        ))
    }
    fn cargo(crate_: &Path, target: &Path) -> (i32, String) {
        command(vec![
            "cargo".into(),
            "test".into(),
            "--offline".into(),
            "--locked".into(),
            "--manifest-path".into(),
            crate_.join("Cargo.toml").display().to_string(),
            "--target-dir".into(),
            target.display().to_string(),
            "--lib".into(),
        ])
        .unwrap()
    }
    fn backdate(path: &Path) {
        fs::File::open(path)
            .unwrap()
            .set_times(
                std::fs::FileTimes::new()
                    .set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1)),
            )
            .unwrap();
    }

    #[test]
    fn actual_cargo_forced_invalidation_backdated_mutants_reuse_dependencies() {
        let work =
            std::env::temp_dir().join(format!("ai-driver-build-slot-{}", std::process::id()));
        fs::create_dir(&work).unwrap();
        let baseline = work.join("baseline");
        fs::create_dir_all(baseline.join("src")).unwrap();
        let dep = work.join("dependency");
        fs::create_dir_all(dep.join("src")).unwrap();
        fs::write(
            dep.join("Cargo.toml"),
            "[package]\nname='slot-dependency'\nversion='0.1.0'\nedition='2021'\n",
        )
        .unwrap();
        fs::write(dep.join("src/lib.rs"), "pub fn expected() -> i32 { 7 }\n").unwrap();
        // Production snapshots still refuse path dependencies; this isolated fixture
        // uses one to prove the package clean retains a real dependency artifact.
        fs::write(baseline.join("Cargo.toml"), format!(
            "[package]\nname='narwhal-automation'\nversion='0.1.0'\nedition='2021'\n[dependencies]\nslot-dependency={{path={:?}}}\n", dep)).unwrap();
        let pristine = "pub fn value() -> i32 { 7 }\n#[test] fn witness() { assert_eq!(value(), slot_dependency::expected()); }\n";
        fs::write(baseline.join("src/lib.rs"), pristine).unwrap();
        let (code, out) = command(vec![
            "cargo".into(),
            "generate-lockfile".into(),
            "--offline".into(),
            "--manifest-path".into(),
            baseline.join("Cargo.toml").display().to_string(),
        ])
        .unwrap();
        assert_eq!(code, 0, "{out}");
        let captured = snapshot_inventory(&baseline).unwrap();
        let slot = work.join("mutation-source");
        let target = work.join("mutation-target");
        reset_mutation_source(&baseline, &slot, &captured).unwrap();
        backdate(&slot.join("src/lib.rs"));
        let (code, out) = cargo(&slot, &target);
        assert_eq!(code, 0, "initial GREEN: {out}");
        let dependency = fs::read_dir(target.join("debug/deps"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("libslot_dependency-")
                    && p.extension().is_some_and(|e| e == "rlib")
            })
            .unwrap();
        let dep_bytes = fs::read(&dependency).unwrap();
        let dep_meta = fs::metadata(&dependency).unwrap();
        for value in [8, 9, 7] {
            fs::write(slot.join("superseded-extra"), "must disappear").unwrap();
            fs::create_dir_all(slot.join("src/obsolete/nested")).unwrap();
            fs::write(slot.join("src/obsolete/nested/stale.rs"), "stale").unwrap();
            reset_mutation_source(&baseline, &slot, &captured).unwrap();
            assert_eq!(snapshot_inventory(&slot).unwrap(), captured);
            assert!(!slot.join("superseded-extra").exists());
            assert!(!slot.join("src/obsolete").exists());
            assert_ne!(
                fs::metadata(slot.join("src/lib.rs")).unwrap().ino(),
                fs::metadata(baseline.join("src/lib.rs")).unwrap().ino()
            );
            fs::write(
                slot.join("src/lib.rs"),
                pristine.replace("{ 7 }", &format!("{{ {value} }}")),
            )
            .unwrap();
            backdate(&slot.join("src/lib.rs"));
            invalidate_producer(&slot, &target, "narwhal-automation", command).unwrap();
            let (code, out) = cargo(&slot, &target);
            if value == 7 {
                assert_eq!(code, 0, "restored GREEN: {out}");
            } else {
                assert_eq!(
                    classify(code, &out, true),
                    Status::Killed,
                    "mutant {value} must be assertion RED: {out}"
                );
                assert!(
                    out.contains(&format!("left: {value}")),
                    "cross-mutant contamination: {out}"
                );
            }
            let meta = fs::metadata(&dependency).unwrap();
            assert_eq!(meta.ino(), dep_meta.ino(), "dependency replaced");
            assert_eq!(
                meta.modified().unwrap(),
                dep_meta.modified().unwrap(),
                "dependency rebuilt"
            );
            assert_eq!(fs::read(&dependency).unwrap(), dep_bytes);
            assert_eq!(snapshot_inventory(&baseline).unwrap(), captured);
        }
        assert!(invalidate_producer(&slot, &target, "missing-package", command).is_err());
        fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn reset_refuses_capture_drift_symlinks_and_failed_clean() {
        let work = std::env::temp_dir().join(format!("ai-driver-reset-{}", std::process::id()));
        fs::create_dir_all(work.join("baseline/src")).unwrap();
        let baseline = work.join("baseline");
        let slot = work.join("slot");
        fs::write(baseline.join("src/input.json"), "original").unwrap();
        let captured = snapshot_inventory(&baseline).unwrap();
        reset_mutation_source(&baseline, &slot, &captured).unwrap();
        fs::write(baseline.join("src/input.json"), "changed").unwrap();
        assert!(reset_mutation_source(&baseline, &slot, &captured).is_err());
        fs::write(baseline.join("src/input.json"), "original").unwrap();
        fs::remove_dir_all(&slot).unwrap();
        std::os::unix::fs::symlink(&baseline, &slot).unwrap();
        assert!(reset_mutation_source(&baseline, &slot, &captured).is_err());
        assert!(snapshot_inventory(&slot).is_err());
        assert!(
            invalidate_producer(
                &baseline,
                &work.join("target"),
                "narwhal-automation",
                |_| Ok((1, "clean failed".into()))
            )
            .is_err()
        );
        fs::remove_dir_all(work).unwrap();
    }
}
