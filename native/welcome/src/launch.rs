//! `--launch`: what the source launcher decides before its native preflight.
//!
//! In order: the exact-save refusal (skipped for `--install`/`--uninstall`), the
//! `NARWHAL3D_LAUNCHER_TEST=native-paths` report, the launch environment applied to
//! this process, desktop integration, the application-runtime check and the native
//! preflight. Then the entry hands over to itself as the supervising welcome window
//! (`--runtime R --bootstrap B -- <arguments>`), replacing this process.
//!
//! `NARWHAL3D_HOST=native` (OURS, opt-in while the Blender host stays the default)
//! starts the native host instead: after the same refusal, environment and desktop
//! steps, the launch becomes `narwhal-host <arguments>` from
//! `artifacts/narwhal_host/<platform>-<arch>/` (development) or
//! `runtime/<platform>-<arch>/bin/` (packaged). A missing native host is an error, never
//! a silent fall back to the Blender host; an unknown value is refused by name.
use crate::{desktop, launch_env, native_paths};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Values the launcher exports only when non-empty; an empty one keeps the inherited value.
const EXPORT_WHEN_SET: [&str; 7] = [
    "NARWHAL_UI_CORE_LIBRARY",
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

/// The supervising start `--launch` ends with.
#[derive(Debug, PartialEq, Eq)]
pub struct Handover {
    /// `true`: `runtime` is the native host. `entry` (the welcome) still shows first and
    /// supervises it with `--native-host`, as the Blender route does (P-H9).
    pub native: bool,
    pub entry: PathBuf,
    pub runtime: PathBuf,
    pub bootstrap: PathBuf,
    pub forwarded: Vec<OsString>,
}

/// `--launch --root R [--platform P --arch A] [--entry E] -- <launcher arguments>`:
/// prepare the launch, then replace this process with `E --runtime .. --bootstrap ..
/// -- <arguments>` (E defaults to this executable). Returns only with an exit status.
pub fn run(args: &[String], forwarded: &[OsString]) -> i32 {
    run_with(
        args,
        forwarded,
        &|k: &str| std::env::var(k).ok(),
        &mut hand_over,
    )
}

#[cfg(unix)]
fn hand_over(h: Handover) -> i32 {
    use std::os::unix::process::CommandExt;
    let error = handover_command(&h).exec();
    eprintln!(
        "narwhal-welcome: could not start {}: {error}",
        h.entry.display()
    );
    2
}

#[cfg(not(unix))]
fn hand_over(h: Handover) -> i32 {
    let status = handover_command(&h).status();
    match status {
        Ok(s) => s.code().unwrap_or(2),
        Err(error) => {
            eprintln!(
                "narwhal-welcome: could not start {}: {error}",
                h.entry.display()
            );
            2
        }
    }
}

/// The command a [`Handover`] runs.
fn handover_command(h: &Handover) -> std::process::Command {
    let mut c = std::process::Command::new(&h.entry);
    c.arg("--runtime").arg(&h.runtime);
    if h.native {
        c.arg("--native-host");
    } else {
        c.arg("--bootstrap").arg(&h.bootstrap);
    }
    c.arg("--").args(&h.forwarded);
    c
}

/// Which modeling host `NARWHAL3D_HOST` selects: the native host is the only one
/// (unset, empty or `native`). `blender` names the removed Blender host and is refused
/// by name, as is any unknown value.
pub fn native_host_selected(value: Option<&str>) -> Result<bool, String> {
    match value.unwrap_or("") {
        "" | "native" => Ok(true),
        "blender" => Err(
            "NARWHAL3D_HOST=blender: the Blender host has been removed; Narwhal 3D runs the native host only"
                .into(),
        ),
        other => Err(format!(
            "NARWHAL3D_HOST={other}: unknown host (the native host is the only host)"
        )),
    }
}

/// The native host executable for `platform`-`arch` under `root`: the development
/// build, else the packaged one.
pub fn native_host(root: &Path, platform: &str, arch: &str) -> Option<PathBuf> {
    let exe = if platform == "windows" {
        "narwhal-host.exe"
    } else {
        "narwhal-host"
    };
    let dir = format!("{platform}-{arch}");
    [
        root.join("artifacts")
            .join("narwhal_host")
            .join(&dir)
            .join(exe),
        root.join("runtime").join(&dir).join("bin").join(exe),
    ]
    .into_iter()
    .find(|p| executable(p))
}

/// The native host's start: `Ok(Some(Err(1)))` not built (reported, no other host to
/// fall back to), `Err` a refused `NARWHAL3D_HOST` value. `Ok(None)` is never returned
/// now that the Blender host is gone; the `Option` keeps the call shape.
pub fn native_start(
    env: &impl Fn(&str) -> Option<String>,
    welcome: &Path,
    root: &Path,
    platform: &str,
    arch: &str,
    forwarded: &[OsString],
) -> Result<Option<Result<Handover, i32>>, String> {
    if !native_host_selected(env("NARWHAL3D_HOST").as_deref())? {
        return Ok(None);
    }
    let Some(entry) = native_host(root, platform, arch) else {
        eprintln!(
            "[narwhal3d] error: NARWHAL3D_HOST=native but the native host (narwhal-host) is not built for {platform}-{arch} under {}/artifacts/narwhal_host or {0}/runtime; no modeling window was opened",
            root.display()
        );
        return Ok(Some(Err(1)));
    };
    Ok(Some(Ok(Handover {
        native: true,
        entry: welcome.to_path_buf(),
        runtime: entry,
        bootstrap: PathBuf::new(),
        forwarded: forwarded.to_vec(),
    })))
}

/// [`run`] with the inherited environment and the hand-over supplied by the caller.
pub fn run_with(
    args: &[String],
    forwarded: &[OsString],
    env: &impl Fn(&str) -> Option<String>,
    handover: &mut dyn FnMut(Handover) -> i32,
) -> i32 {
    match run_inner(args, forwarded, env, handover) {
        Ok(code) => code,
        Err(error) => {
            native_paths::report_error(&error);
            2
        }
    }
}

fn run_inner(
    own: &[String],
    forwarded: &[OsString],
    env: &impl Fn(&str) -> Option<String>,
    handover: &mut dyn FnMut(Handover) -> i32,
) -> Result<i32, String> {
    let mut root = None;
    let mut entry = None;
    let mut platform = None;
    let mut arch = None;
    let mut rest = own.iter();
    while let Some(flag) = rest.next() {
        let value = rest.next().ok_or(format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--root" => root = Some(value.clone()),
            "--platform" => platform = Some(value.clone()),
            "--arch" => arch = Some(value.clone()),
            "--entry" => entry = Some(PathBuf::from(value)),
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
    let first = forwarded.first().and_then(|a| a.to_str());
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
        return Ok(0);
    }
    paths.push("--launch-env".into());
    let lines = parse_lines(&native_paths::run_with(&paths, env)?);
    // The desktop tools and the preflight see the same environment as the runtime.
    for (k, v) in exports(&lines) {
        std::env::set_var(k, v);
    }
    // Launcher values are not exported, but an inherited exported one takes the new value.
    for (k, v) in &lines {
        if (k == "BLENDER" || k == "OCCT_LIBRARY_DIR") && env(k).is_some() {
            std::env::set_var(k, v);
        }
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
                return Ok(0);
            }
        } else if install {
            // A mounted AppImage is temporary: the desktop integrates the image itself.
            println!(
                "[narwhal3d] AppImage desktop integration is managed by the desktop environment"
            );
            return Ok(0);
        }
    } else if install {
        println!("[narwhal3d] desktop integration is not implemented for {platform} source builds");
        return Ok(0);
    }
    let welcome = match &entry {
        Some(entry) => entry.clone(),
        None => {
            std::env::current_exe().map_err(|e| format!("cannot locate the welcome entry: {e}"))?
        }
    };
    if let Some(start) = native_start(env, &welcome, Path::new(&root), &platform, &arch, forwarded)?
    {
        let _ = std::io::stdout().flush();
        return Ok(match start {
            Ok(h) => handover(h),
            Err(code) => code,
        });
    }
    Err("the native host start declined without a reason (no other host exists)".into())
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
    fn exports_follow_the_former_launcher_loop() {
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
            exports(&lines),
            pairs(&[
                ("NARWHAL_PURE_CORE", "/p.so"),
                ("LD_LIBRARY_PATH", "/r/occt"),
                ("NARWHAL3D_BUNDLED_CXX_DIR", "/r/lib/cxx"),
                ("PATH", ""),
                ("NARWHAL_DOCUMENT_CORE", "/r/core"),
            ])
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

    fn launch(root: &Path, first: &str) -> (i32, Option<Handover>) {
        // Off Linux, so no desktop integration touches this machine.
        let args: Vec<String> = [
            "--root",
            root.to_str().unwrap(),
            "--platform",
            "windows",
            "--arch",
            "x86_64",
            "--entry",
            "/entry",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let forwarded = [OsString::from(first), OsString::from("more")];
        let mut seen = None;
        // Only what the launcher was given: the test process's own variables do not leak in.
        let code = run_with(&args, &forwarded, &|_: &str| None, &mut |h| {
            seen = Some(h);
            7
        });
        (code, seen)
    }

    #[test]
    fn launch_refuses_finishes_or_hands_over_in_launcher_order() {
        let t = Tree(std::env::temp_dir().join(format!("nw-launch-{}", std::process::id())));
        let _ = fs::remove_dir_all(&t.0);
        fs::create_dir_all(&t.0).unwrap();
        let r = &t.0;
        // Desktop requests skip the exact-save requirement and finish here.
        assert_eq!(launch(r, "--install"), (0, None));
        assert_eq!(launch(r, "--uninstall"), (0, None));
        // A launch without an exact-save helper is refused before anything else.
        assert_eq!(launch(r, "model.3dm"), (2, None));
        exec(r.join("narwhal3d/kernel/bin/brep_writer-windows-x86_64"));
        // ...then a native host that is not built ends it with status 1 (there is no
        // Blender host to fall back to, even when its old runtime is still on disk).
        assert_eq!(launch(r, "model.3dm"), (1, None));
        exec(r.join(launch_env::STOCK_RUNTIME));
        assert_eq!(launch(r, "model.3dm"), (1, None));
        let host = r.join("artifacts/narwhal_host/windows-x86_64/narwhal-host.exe");
        exec(host.clone());
        // ...otherwise the entry takes over as the supervisor of the native host, with
        // the arguments intact.
        assert_eq!(
            launch(r, "model.3dm"),
            (
                7,
                Some(Handover {
                    native: true,
                    entry: "/entry".into(),
                    runtime: host,
                    bootstrap: PathBuf::new(),
                    forwarded: vec!["model.3dm".into(), "more".into()],
                })
            )
        );
    }

    /// The native host is the only host: unset, empty or `NARWHAL3D_HOST=native` starts
    /// it with only the launcher's arguments; a missing build is an error (no fall
    /// back); `blender` names the removed host and an unknown value is refused by name. (Tested on `native_start`,
    /// which `run_inner` calls before the runtime check: `run_with` sets this process's
    /// PATH, which other tests spawning tools would race with.)
    #[test]
    fn the_native_host_switch() {
        let t = Tree(std::env::temp_dir().join(format!("nw-launch-nh-{}", std::process::id())));
        let _ = fs::remove_dir_all(&t.0);
        fs::create_dir_all(&t.0).unwrap();
        let r = &t.0;
        let go = |host: Option<&str>| {
            let host = host.map(str::to_string);
            let env = move |k: &str| (k == "NARWHAL3D_HOST").then(|| host.clone()).flatten();
            native_start(
                &env,
                Path::new("/welcome"),
                r,
                "windows",
                "x86_64",
                &[OsString::from("m.3dm")],
            )
        };
        assert!(
            matches!(go(Some("native")), Ok(Some(Err(1)))),
            "not built: no fall back"
        );
        assert!(
            matches!(go(None), Ok(Some(Err(1)))),
            "unset selects the native host"
        );
        assert!(matches!(go(Some("")), Ok(Some(Err(1)))));
        assert!(go(Some("qt")).unwrap_err().contains("NARWHAL3D_HOST=qt"));
        assert!(go(Some("blender"))
            .unwrap_err()
            .contains("the Blender host has been removed"));
        let packaged = r.join("runtime/windows-x86_64/bin/narwhal-host.exe");
        exec(packaged.clone());
        let h = go(Some("native")).unwrap().unwrap().unwrap();
        assert_eq!((h.native, &h.runtime), (true, &packaged));
        assert_eq!(
            h.entry,
            Path::new("/welcome"),
            "the welcome shows first (P-H9)"
        );
        let dev = r.join("artifacts/narwhal_host/windows-x86_64/narwhal-host.exe");
        exec(dev.clone());
        let h = go(Some("native")).unwrap().unwrap().unwrap();
        assert_eq!(h.runtime, dev, "the development build first");
        let args: Vec<_> = handover_command(&h)
            .get_args()
            .map(|a| a.to_owned())
            .collect();
        let dev_s = dev.into_os_string();
        assert_eq!(
            args,
            [
                "--runtime".into(),
                dev_s,
                "--native-host".into(),
                "--".into(),
                "m.3dm".into()
            ],
            "the welcome supervises the native host with only the launcher's arguments"
        );
        let b = Handover {
            native: false,
            entry: "/entry".into(),
            runtime: "/rt".into(),
            bootstrap: "/b.py".into(),
            forwarded: vec!["m.3dm".into()],
        };
        let args: Vec<_> = handover_command(&b)
            .get_args()
            .map(|a| a.to_owned())
            .collect();
        assert_eq!(
            args,
            ["--runtime", "/rt", "--bootstrap", "/b.py", "--", "m.3dm"]
        );
    }
}
