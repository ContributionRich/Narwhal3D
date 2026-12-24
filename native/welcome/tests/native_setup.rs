//! The native route a fresh clone starts by default: `scripts/setup_dev_native.sh` builds
//! and stages narwhal-host with the exact kernel and the file dialogs, fetches no Blender,
//! and ends with the host's own preflight; no build path makes a host without them.
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The native route's commands (`--plan` prints them, unescaped here, without running).
fn plan() -> Vec<String> {
    let out = Command::new("bash")
        .arg(root().join("scripts/setup_dev_native.sh"))
        .arg("--plan")
        .env_remove("NARWHAL3D_HOST")
        .output()
        .expect("bash");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| l.replace('\\', ""))
        .filter(|l| !l.trim().is_empty())
        .collect()
}

#[test]
fn the_default_setup_builds_the_exact_dialogs_host_and_no_blender() {
    let plan = plan();
    let commands: Vec<&String> = plan.iter().filter(|l| !l.starts_with("==>")).collect();
    let host = commands
        .iter()
        .find(|l| l.contains("cargo") && l.contains("native/narwhal_host/Cargo.toml"))
        .expect("the native host is built");
    assert!(
        host.contains(" build ") && host.contains("--features exact,dialogs"),
        "{host}"
    );
    for crate_ in ["converter_supervisor", "welcome", "geometry_core"] {
        assert!(
            commands
                .iter()
                .any(|l| l.contains("cargo") && l.contains(&format!("native/{crate_}/Cargo.toml"))),
            "{crate_} is built"
        );
    }
    assert!(
        commands
            .iter()
            .any(|l| l.starts_with("cp ") && l.contains("artifacts/narwhal_host/linux-x86_64")),
        "the host is staged where the launcher finds it"
    );
    for line in &plan {
        let l = line.to_lowercase();
        assert!(
            !l.contains("blender") && !l.contains("appimage") && !l.contains("python"),
            "the native route needs no Blender runtime: {line}"
        );
    }
    let last = commands.last().unwrap();
    assert!(
        last.trim_end()
            .ends_with("artifacts/narwhal_host/linux-x86_64/narwhal-host --preflight"),
        "{last}"
    );
}

/// Every script or workflow that builds narwhal-host builds it with `exact,dialogs`, so
/// no staged or packaged host lacks the exact kernel or the file dialogs.
#[test]
fn every_host_build_pins_exact_and_dialogs() {
    let root = root();
    let mut files = vec![root.join("run_tests.sh")];
    for dir in ["scripts", ".github/workflows", "packaging"] {
        let mut stack = vec![root.join(dir)];
        while let Some(d) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p
                    .extension()
                    .is_some_and(|x| ["sh", "ps1", "yml", "yaml"].contains(&x.to_str().unwrap()))
                {
                    files.push(p);
                }
            }
        }
    }
    let mut builds = 0;
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap_or_default();
        // Join continuation lines into logical commands.
        let joined = text.replace("\\\n", " ").replace("`\n", " ");
        for line in joined.lines() {
            let builds_host = line.contains("cargo")
                && line.contains(" build ")
                && (line.contains("narwhal_host/Cargo.toml") || line.contains("-p narwhal-host"));
            if builds_host {
                builds += 1;
                let pinned = line.contains("exact,dialogs") || line.contains("$HOST_FEATURES");
                assert!(pinned, "{}: {line}", f.display());
            }
        }
    }
    assert!(builds >= 1, "the setup script builds the host");
}
