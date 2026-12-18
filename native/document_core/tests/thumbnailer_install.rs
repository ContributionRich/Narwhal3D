// SPDX-License-Identifier: GPL-3.0-or-later

//! The launcher installs a freedesktop thumbnailer that runs this core's `thumbnail`
//! command, and `--uninstall` removes it. Everything runs in a temporary HOME and
//! XDG tree with the desktop database tools stubbed, so the real session is untouched.
#![cfg(target_os = "linux")]

mod support;

use narwhal_document_core::png;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const CORE: &str = env!("CARGO_BIN_EXE_narwhal-document-core");

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(label: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "narwhal-thumbnailer-test-{}-{label}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        fs::create_dir_all(root.join("app/launch")).unwrap();
        fs::copy(
            repository.join("narwhal3d.sh"),
            root.join("app/narwhal3d.sh"),
        )
        .unwrap();
        for name in [
            "narwhal3d.desktop.in",
            "narwhal3d-3dm.xml",
            "narwhal3d-project.xml",
            "narwhal3d.thumbnailer.in",
        ] {
            fs::copy(
                repository.join("launch").join(name),
                root.join("app/launch").join(name),
            )
            .unwrap();
        }
        // The launcher's desktop integration runs in the welcome entry.
        let welcome = std::env::var_os("NARWHAL_WELCOME_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| repository.join("artifacts/welcome/linux-x86_64/narwhal-welcome"));
        assert!(
            welcome.is_file(),
            "the welcome entry is required (build native/welcome and stage it, or set NARWHAL_WELCOME_BIN): {}",
            welcome.display()
        );
        let staged = root.join("app/artifacts/welcome/linux-x86_64/narwhal-welcome");
        fs::create_dir_all(staged.parent().unwrap()).unwrap();
        fs::copy(&welcome, &staged).unwrap();
        fs::create_dir_all(root.join("stubs")).unwrap();
        for (tool, body) in [
            // A desktop that already knows .3dm under its own type name.
            (
                "xdg-mime",
                "[ \"$1 $2\" = \"query filetype\" ] && echo model/x-test-3dm\nexit 0",
            ),
            ("update-mime-database", "exit 0"),
            ("update-desktop-database", "exit 0"),
            ("desktop-file-validate", "exit 0"),
        ] {
            let path = root.join("stubs").join(tool);
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        for directory in ["home", "data", "config"] {
            fs::create_dir_all(root.join(directory)).unwrap();
        }
        Self { root }
    }

    fn launcher(&self, argument: &str, core: &str) -> String {
        let output = Command::new("bash")
            .arg(self.root.join("app/narwhal3d.sh"))
            .arg(argument)
            .env_clear()
            .env("HOME", self.root.join("home"))
            .env("XDG_DATA_HOME", self.root.join("data"))
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.root.join("stubs").display()),
            )
            .env("NARWHAL_DOCUMENT_CORE", core)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "launcher {argument} failed: {text}"
        );
        text
    }

    fn thumbnailer(&self) -> PathBuf {
        self.root.join("data/thumbnailers/narwhal3d.thumbnailer")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Run an Exec line the way a file manager does: quoted program, %i %o %s fields.
fn run_exec(exec: &str, input: &Path, output: &Path, size: u32) -> bool {
    let rest = exec.strip_prefix('"').expect("program path is quoted");
    let (program, arguments) = rest.split_once('"').unwrap();
    let arguments: Vec<String> = arguments
        .split_whitespace()
        .map(|field| match field {
            "%i" => input.display().to_string(),
            "%o" => output.display().to_string(),
            "%s" => size.to_string(),
            other => other.to_string(),
        })
        .collect();
    Command::new(program)
        .args(arguments)
        .status()
        .unwrap()
        .success()
}

#[test]
fn install_writes_a_working_thumbnailer_and_uninstall_removes_it() {
    let sandbox = Sandbox::new("install");
    sandbox.launcher("--install", CORE);
    let entry = fs::read_to_string(sandbox.thumbnailer()).expect("thumbnailer installed");
    let field = |key: &str| {
        entry
            .lines()
            .find_map(|line| line.strip_prefix(&format!("{key}=")))
            .unwrap_or_else(|| panic!("{key} missing from {entry}"))
            .to_string()
    };
    assert_eq!(entry.lines().next(), Some("[Thumbnailer Entry]"));
    assert_eq!(field("TryExec"), CORE);
    assert_eq!(field("Exec"), format!("\"{CORE}\" thumbnail %i %o %s"));
    let types: Vec<String> = field("MimeType")
        .split_terminator(';')
        .map(String::from)
        .collect();
    for expected in [
        "application/x-narwhal3d-project",
        "application/x-3dm",
        "model/x-test-3dm",
    ] {
        assert!(
            types.iter().any(|kind| kind == expected),
            "{expected} missing: {types:?}"
        );
    }
    assert!(
        !sandbox.root.join("home/.local/share/thumbnailers").exists(),
        "XDG_DATA_HOME wins"
    );

    let model = sandbox.root.join("model.3dm");
    fs::write(&model, support::reference_archive()).unwrap();
    let thumbnail = sandbox.root.join("thumbnail.png");
    assert!(run_exec(&field("Exec"), &model, &thumbnail, 6));
    let image = png::decode(&fs::read(&thumbnail).unwrap()).unwrap();
    assert_eq!((image.width, image.height), (6, 4));

    sandbox.launcher("--uninstall", CORE);
    assert!(!sandbox.thumbnailer().exists());
    assert!(!sandbox
        .root
        .join("home/.local/share/applications/narwhal3d.desktop")
        .exists());
}

#[test]
fn a_core_without_previews_never_becomes_the_thumbnailer() {
    let sandbox = Sandbox::new("incapable");
    fs::create_dir_all(sandbox.thumbnailer().parent().unwrap()).unwrap();
    fs::write(
        sandbox.thumbnailer(),
        "[Thumbnailer Entry]\nExec=/stale thumbnail %i %o %s\n",
    )
    .unwrap();
    let text = sandbox.launcher("--install", "/bin/true");
    assert!(
        !sandbox.thumbnailer().exists(),
        "a stale entry must be removed: {text}"
    );
    assert!(text.contains("thumbnails not installed"), "{text}");
}
