//! `--launch`: what the source launcher decides before its native preflight.
//!
//! In order: the exact-save refusal (skipped for `--install`/`--uninstall`), the
//! `NARWHAL3D_LAUNCHER_TEST=native-paths` report, the launch environment applied to
//! this process, desktop integration, and the application-runtime check. On success
//! the launcher receives a shell script (assignments, or `exit 0` when the request
//! is finished) on its own descriptor, so desktop output keeps the real stdout.
use crate::{desktop, launch_env, native_paths};
use std::io::Write;
use std::path::Path;

/// Values the launcher exports only when non-empty; an empty one keeps the inherited value.
const EXPORT_WHEN_SET: [&str; 6] = [
    "NARWHAL_PURE_CORE",
    "NARWHAL_SELECTION_CORE",
    "NARWHAL_CDR_CORE",
    "NARWHAL_GEOMETRY_CORE",
    "NARWHAL_PLATFORM_CORE",
    "NARWHAL3D_BREP_WRITER",
];
/// Values the launcher always exports.
const EXPORT_ALWAYS: [&str; 4] = [
    "LD_LIBRARY_PATH",
    crate::cxx_runtime::BUNDLED_CXX_ENV,
    "PATH",
    "NARWHAL_DOCUMENT_CORE",
];

/// Single-quoted POSIX shell word for any text.
pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// The variables to export, in order, from `--native-paths --launch-env` lines.
pub fn exports(lines: &[(String, String)]) -> Vec<(String, String)> {
    lines
        .iter()
        .filter(|(k, v)| {
            EXPORT_ALWAYS.contains(&k.as_str())
                || (EXPORT_WHEN_SET.contains(&k.as_str()) && !v.is_empty())
        })
        .cloned()
        .collect()
}

/// The launcher script: the runtime and OCCT paths, then every export.
pub fn script(lines: &[(String, String)]) -> String {
    let mut out = String::new();
    // Launcher values: not exported, but an inherited exported one takes the new value.
    for (k, v) in lines {
        if k == "BLENDER" || k == "OCCT_LIBRARY_DIR" {
            out.push_str(&format!("{k}={}\n", quote(v)));
        }
    }
    for (k, v) in exports(lines) {
        out.push_str(&format!("export {k}={}\n", quote(&v)));
    }
    out
}

/// Desktop action for the launcher's first argument.
pub fn desktop_action(first: Option<&str>) -> &'static str {
    match first {
        Some("--install") => "install",
        Some("--uninstall") => "uninstall",
        _ => "refresh",
    }
}

fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn parse_lines(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// `--launch --root R [--platform P --arch A] -- <launcher arguments>`. Returns the
/// exit status; on status 0 the script for the launcher has been written to `script_out`.
pub fn run(args: &[String], script_out: &mut dyn Write) -> i32 {
    run_with(args, script_out, &|k: &str| std::env::var(k).ok())
}

/// [`run`] with the launcher's inherited environment supplied by the caller.
pub fn run_with(
    args: &[String],
    script_out: &mut dyn Write,
    env: &impl Fn(&str) -> Option<String>,
) -> i32 {
    match run_inner(args, script_out, env) {
        Ok(code) => code,
        Err(error) => {
            native_paths::report_error(&error);
            2
        }
    }
}

fn run_inner(
    args: &[String],
    script_out: &mut dyn Write,
    env: &impl Fn(&str) -> Option<String>,
) -> Result<i32, String> {
    let split = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let (own, forwarded) = (&args[..split], args.get(split + 1..).unwrap_or(&[]));
    let mut root = None;
    let mut platform = None;
    let mut arch = None;
    let mut rest = own.iter();
    while let Some(flag) = rest.next() {
        let value = rest.next().ok_or(format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--root" => root = Some(value.clone()),
            "--platform" => platform = Some(value.clone()),
            "--arch" => arch = Some(value.clone()),
            other => return Err(format!("unknown option {other}")),
        }
    }
    let root: String = root.ok_or("--root is required")?;
    let (platform, arch) = match (platform, arch) {
        (Some(p), Some(a)) => (p, a),
        (None, None) => {
            let (p, a) = launch_env::host_platform()?;
            (p.to_string(), a.to_string())
        }
        _ => return Err("--platform and --arch go together".into()),
    };
    let first = forwarded.first().map(String::as_str);
    let action = desktop_action(first);
    let mut paths: Vec<String> = ["--root", &root, "--platform", &platform, "--arch", &arch]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if action == "refresh" {
        paths.push("--require-brep-writer".into());
    }
    if env("NARWHAL3D_LAUNCHER_TEST").as_deref() == Some("native-paths") {
        paths.push("--launcher-test".into());
        let report = native_paths::run_with(&paths, env)?;
        print!("{report}");
        let _ = std::io::stdout().flush();
        return finish(script_out, "exit 0\n");
    }
    paths.push("--launch-env".into());
    let lines = parse_lines(&native_paths::run_with(&paths, env)?);
    // The desktop tools and the preflight see the same environment as the runtime.
    for (k, v) in exports(&lines) {
        std::env::set_var(k, v);
    }
    let install = action != "refresh";
    if platform == "linux" {
        if env("NARWHAL3D_APPIMAGE").as_deref() != Some("1") {
            // A refresh failure never blocks a launch; install/uninstall end here.
            let desktop: Vec<String> = [action, "--root", &root, "--platform", &platform]
                .iter()
                .chain(&["--arch", arch.as_str()])
                .map(|s| s.to_string())
                .collect();
            if let Err(error) = desktop::run(&desktop) {
                eprintln!("narwhal-welcome: {error}");
            }
            if install {
                return finish(script_out, "exit 0\n");
            }
        } else if install {
            // A mounted AppImage is temporary: the desktop integrates the image itself.
            println!(
                "[narwhal3d] AppImage desktop integration is managed by the desktop environment"
            );
            return finish(script_out, "exit 0\n");
        }
    } else if install {
        println!("[narwhal3d] desktop integration is not implemented for {platform} source builds");
        return finish(script_out, "exit 0\n");
    }
    let blender = lines
        .iter()
        .find(|(k, _)| k == "BLENDER")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    if !executable(Path::new(&blender)) {
        eprintln!("[narwhal3d] error: application runtime not found at {blender}");
        return Ok(1);
    }
    finish(script_out, &script(&lines))
}

fn finish(script_out: &mut dyn Write, text: &str) -> Result<i32, String> {
    let _ = std::io::stdout().flush();
    script_out
        .write_all(text.as_bytes())
        .and_then(|()| script_out.flush())
        .map_err(|e| format!("could not hand the launch script to the launcher: {e}"))?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn quoting_survives_every_shell_character() {
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's $HOME \"q\" `x`"), "'it'\\''s $HOME \"q\" `x`'");
        assert_eq!(quote(""), "''");
    }

    #[test]
    fn script_assigns_launcher_values_and_exports_like_the_launcher_loop() {
        let lines = pairs(&[
            ("NARWHAL_PURE_CORE", "/p.so"),
            ("NARWHAL_CDR_CORE", ""),
            ("NARWHAL3D_BREP_WRITER", ""),
            ("BLENDER", "/r/blender"),
            ("OCCT_LIBRARY_DIR", "/r/occt"),
            ("LD_LIBRARY_PATH", "/r/occt"),
            ("NARWHAL3D_BUNDLED_CXX_DIR", "/r/lib/cxx"),
            ("PATH", ""),
            ("NARWHAL_DOCUMENT_CORE", "/r/core"),
            ("SOMETHING_ELSE", "x"),
        ]);
        assert_eq!(
            script(&lines),
            "BLENDER='/r/blender'\nOCCT_LIBRARY_DIR='/r/occt'\n\
             export NARWHAL_PURE_CORE='/p.so'\nexport LD_LIBRARY_PATH='/r/occt'\n\
             export NARWHAL3D_BUNDLED_CXX_DIR='/r/lib/cxx'\nexport PATH=''\n\
             export NARWHAL_DOCUMENT_CORE='/r/core'\n"
        );
    }

    #[test]
    fn desktop_action_follows_the_first_argument_only() {
        assert_eq!(desktop_action(Some("--install")), "install");
        assert_eq!(desktop_action(Some("--uninstall")), "uninstall");
        assert_eq!(desktop_action(Some("model.3dm")), "refresh");
        assert_eq!(desktop_action(None), "refresh");
    }

    struct Tree(PathBuf);
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn exec(path: PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"x").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn launch(root: &Path, first: &str) -> (i32, String) {
        // Off Linux, so no desktop integration touches this machine.
        let args: Vec<String> = [
            "--root",
            root.to_str().unwrap(),
            "--platform",
            "windows",
            "--arch",
            "x86_64",
            "--",
            first,
            "more",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let mut out = Vec::new();
        // Only what the launcher was given: the test process's own variables do not leak in.
        let code = run_with(&args, &mut out, &|_: &str| None);
        (code, String::from_utf8(out).unwrap())
    }

    #[test]
    fn launch_refuses_finishes_or_hands_over_in_launcher_order() {
        let t = Tree(std::env::temp_dir().join(format!("nw-launch-{}", std::process::id())));
        let _ = fs::remove_dir_all(&t.0);
        fs::create_dir_all(&t.0).unwrap();
        let r = &t.0;
        // Desktop requests skip the exact-save requirement and finish here.
        assert_eq!(launch(r, "--install"), (0, "exit 0\n".into()));
        assert_eq!(launch(r, "--uninstall"), (0, "exit 0\n".into()));
        // A launch without an exact-save helper is refused before anything else.
        assert_eq!(launch(r, "model.3dm"), (2, String::new()));
        exec(r.join("narwhal3d/kernel/bin/brep_writer-windows-x86_64"));
        // ...then a missing runtime ends it with status 1.
        assert_eq!(launch(r, "model.3dm"), (1, String::new()));
        exec(r.join(launch_env::STOCK_RUNTIME));
        let stock = r.join(launch_env::STOCK_RUNTIME);
        assert_eq!(
            launch(r, "model.3dm"),
            (0, format!("BLENDER={}\n", quote(stock.to_str().unwrap())))
        );
    }
}
