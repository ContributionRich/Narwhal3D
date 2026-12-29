//! `--launch`: what the source launcher decides before its native preflight.
//!
//! In order: the exact-save refusal (skipped for `--install`/`--uninstall`), the
//! `NARWHAL3D_LAUNCHER_TEST=native-paths` report, the launch environment applied to
//! this process, desktop integration, the application-runtime check and the native
//! preflight. Then the entry hands over to itself as the supervising welcome window
//! (`--runtime R --bootstrap B -- <arguments>`), replacing this process.
//!
//! The native host is the only host (OURS; `NARWHAL3D_HOST` unset, empty or `native`):
//! after the same refusal, environment and desktop steps, the launch becomes
//! `narwhal-host <arguments>` from `artifacts/narwhal_host/<platform>-<arch>/`
//! (development) or `runtime/<platform>-<arch>/bin/` (packaged), once its own native
//! preflight (`narwhal-host --preflight`) passed. A missing or failing native host is an
//! error; there is no other host to fall back to. `NARWHAL3D_HOST=blender` names the
//! removed Blender host and, like an unknown value, is refused by name.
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
/// fall back to), `Ok(Some(Err(2)))` its native preflight failed (reported and logged),
/// `Err` a refused `NARWHAL3D_HOST` value. `Ok(None)` is never returned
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
            "[narwhal3d] error: the native host (narwhal-host) is not built for {platform}-{arch} under {}/artifacts/narwhal_host or {0}/runtime (build it with scripts/setup_dev_native.sh); no modeling window was opened",
            root.display()
        );
        return Ok(Some(Err(1)));
    };
    if !native_preflight(&entry) {
        report_startup_failure(env);
        return Ok(Some(Err(2)));
    }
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

/// The package formats a launcher may declare (`--package-format`); anything else is refused.
fn package_format(value: &str) -> Result<&'static str, String> {
    match value {
        "windows-setup" => Ok("windows-setup"),
        other => Err(format!("unknown package format {other:?}")),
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
            // The installer records how this copy was installed; the update check reads it.
            "--package-format" => {
                std::env::set_var("NARWHAL3D_PACKAGE_FORMAT", package_format(value)?)
            }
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
        if k == "OCCT_LIBRARY_DIR" && env(k).is_some() {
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

/// The native host checks its own required components (`narwhal-host --preflight`:
/// linked cores, exact OCCT kernel, supervised Cap, file dialogs). It prints its own
/// reason; a missing shared library is reported by the system loader before it runs.
fn native_preflight(host: &Path) -> bool {
    std::process::Command::new(host)
        .arg("--preflight")
        .stdin(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Shown on stderr and appended to the startup log when the native check fails.
pub const STARTUP_ERROR: &str = "Narwhal 3D cannot start because required native components \
are missing or incompatible. Rebuild or reinstall matching components. No modeling window was opened.";

/// The startup log a desktop launch can be read from (no host dialog program).
pub fn startup_log(env: &impl Fn(&str) -> Option<String>) -> std::path::PathBuf {
    match env("NARWHAL3D_DATA_DIR").filter(|v| !v.is_empty()) {
        Some(dir) => Path::new(&dir).join("startup-error.log"),
        None => Path::new(&env("HOME").unwrap_or_default())
            .join(".local/share/narwhal3d/startup-error.log"),
    }
}

/// `YYYY-MM-DDTHH:MM:SS+hhmm` in local time (strftime `%Y-%m-%dT%H:%M:%S%z`).
pub fn local_timestamp(unix_seconds: i64) -> String {
    let (fields, offset) = local_fields(unix_seconds);
    let [y, mo, d, h, mi, s] = fields;
    let sign = if offset < 0 { '-' } else { '+' };
    let minutes = offset.unsigned_abs() / 60;
    format!(
        "{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}{sign}{:02}{:02}",
        minutes / 60,
        minutes % 60
    )
}

#[cfg(unix)]
fn local_fields(unix_seconds: i64) -> ([i64; 6], i64) {
    let time: libc::time_t = unix_seconds as libc::time_t;
    // SAFETY: localtime_r writes only into the zeroed tm we own.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ok = !unsafe { libc::localtime_r(&time, &mut tm) }.is_null();
    if !ok {
        return (utc_fields(unix_seconds), 0);
    }
    (
        [
            tm.tm_year as i64 + 1900,
            tm.tm_mon as i64 + 1,
            tm.tm_mday as i64,
            tm.tm_hour as i64,
            tm.tm_min as i64,
            tm.tm_sec as i64,
        ],
        tm.tm_gmtoff as i64,
    )
}

#[cfg(not(unix))]
fn local_fields(unix_seconds: i64) -> ([i64; 6], i64) {
    (utc_fields(unix_seconds), 0)
}

/// Civil UTC date and time (days-from-civil inverse).
fn utc_fields(unix_seconds: i64) -> [i64; 6] {
    let days = unix_seconds.div_euclid(86_400);
    let secs = unix_seconds.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    [y, m, d, secs / 3600, secs % 3600 / 60, secs % 60]
}

fn report_startup_failure(env: &impl Fn(&str) -> Option<String>) {
    eprintln!("[narwhal3d] required native startup check failed; graphical runtime not launched");
    eprintln!("[narwhal3d] {STARTUP_ERROR}");
    let log = startup_log(env);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default();
    let line = format!("{} {STARTUP_ERROR}\n", local_timestamp(now));
    let written = log
        .parent()
        .is_some_and(|dir| std::fs::create_dir_all(dir).is_ok())
        && std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .and_then(|mut f| f.write_all(line.as_bytes()))
            .is_ok();
    if written {
        eprintln!("[narwhal3d] written to {}", log.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_installer_package_format_is_accepted() {
        assert_eq!(package_format("windows-setup"), Ok("windows-setup"));
        for bad in ["", "windows-portable-exe", "appimage", "Windows-Setup"] {
            assert!(package_format(bad).is_err(), "{bad}");
        }
    }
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

    /// A stand-in native host whose `--preflight` exits `status` (any other use: 99).
    fn host(path: PathBuf, status: i32) {
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            format!("#!/bin/sh\n[ \"$*\" = --preflight ] || exit 99\nexit {status}\n"),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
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
        exec(r.join("tools/blender-5.2.2-linux-x64/blender"));
        assert_eq!(launch(r, "model.3dm"), (1, None));
        let host_exe = r.join("artifacts/narwhal_host/windows-x86_64/narwhal-host.exe");
        host(host_exe.clone(), 0);
        // ...otherwise the entry takes over as the supervisor of the native host, with
        // the arguments intact.
        assert_eq!(
            launch(r, "model.3dm"),
            (
                7,
                Some(Handover {
                    native: true,
                    entry: "/entry".into(),
                    runtime: host_exe,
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
        let data = r.join("data");
        let go = |host: Option<&str>| {
            let host = host.map(str::to_string);
            let data = data.to_string_lossy().into_owned();
            let env = move |k: &str| match k {
                "NARWHAL3D_HOST" => host.clone(),
                "NARWHAL3D_DATA_DIR" => Some(data.clone()),
                _ => None,
            };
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
        host(packaged.clone(), 0);
        let h = go(None).unwrap().unwrap().unwrap();
        assert_eq!((h.native, &h.runtime), (true, &packaged));
        assert_eq!(
            h.entry,
            Path::new("/welcome"),
            "the welcome shows first (P-H9)"
        );
        assert!(
            !data.join("startup-error.log").exists(),
            "a passing preflight logs nothing"
        );
        let dev = r.join("artifacts/narwhal_host/windows-x86_64/narwhal-host.exe");
        host(dev.clone(), 0);
        let h = go(Some("native")).unwrap().unwrap().unwrap();
        assert_eq!(h.runtime, dev, "the development build first");
        let args: Vec<_> = handover_command(&h)
            .get_args()
            .map(|a| a.to_owned())
            .collect();
        let dev_s = dev.clone().into_os_string();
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
        // A failing native preflight opens no window and is logged as the Blender
        // route's failed check is.
        host(dev.clone(), 2);
        assert!(matches!(go(None), Ok(Some(Err(2)))));
        let log = fs::read_to_string(data.join("startup-error.log")).unwrap();
        assert!(log.ends_with(&format!(" {STARTUP_ERROR}\n")), "{log}");
        // A host the system cannot run (e.g. a missing library) fails the same way.
        exec(dev);
        assert!(matches!(go(None), Ok(Some(Err(2)))));
        assert_eq!(
            fs::read_to_string(data.join("startup-error.log"))
                .unwrap()
                .lines()
                .count(),
            2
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

    #[test]
    fn utc_civil_fields_and_offset_format() {
        assert_eq!(utc_fields(0), [1970, 1, 1, 0, 0, 0]);
        assert_eq!(utc_fields(951_825_599), [2000, 2, 29, 11, 59, 59]);
        assert_eq!(utc_fields(-1), [1969, 12, 31, 23, 59, 59]);
        // The local offset comes from the C library, as bash's printf %(...)T does.
        let stamp = local_timestamp(0);
        assert_eq!(stamp.len(), "1970-01-01T00:00:00+0000".len(), "{stamp}");
        assert!(matches!(stamp.as_bytes()[19], b'+' | b'-'), "{stamp}");
    }

    #[test]
    fn startup_log_follows_the_data_dir_else_home() {
        let env = |k: &str| match k {
            "HOME" => Some("/h".to_string()),
            "NARWHAL3D_DATA_DIR" => Some("/d".to_string()),
            _ => None,
        };
        assert_eq!(startup_log(&env), Path::new("/d/startup-error.log"));
        let empty = |k: &str| match k {
            "HOME" => Some("/h".to_string()),
            "NARWHAL3D_DATA_DIR" => Some(String::new()),
            _ => None,
        };
        assert_eq!(
            startup_log(&empty),
            Path::new("/h/.local/share/narwhal3d/startup-error.log")
        );
    }

    #[test]
    fn local_timestamp_matches_strftime_in_this_time_zone() {
        // GNU date (`--date=@t`) formats with the same C library rules as
        // bash's printf %(...)T; BSD date (macOS) takes `-r t` instead.
        let fmt = "+%Y-%m-%dT%H:%M:%S%z";
        for t in [0i64, 1_000_000_000, 1_782_000_000] {
            let gnu = std::process::Command::new("date")
                .arg(format!("--date=@{t}"))
                .arg(fmt)
                .output();
            let rendered = match gnu {
                Ok(out) if out.status.success() && !out.stdout.is_empty() => {
                    String::from_utf8_lossy(&out.stdout).trim().to_string()
                }
                _ => {
                    let Ok(out) = std::process::Command::new("date")
                        .arg("-r")
                        .arg(t.to_string())
                        .arg(fmt)
                        .output()
                    else {
                        return;
                    };
                    if !out.status.success() || out.stdout.is_empty() {
                        return;
                    }
                    String::from_utf8_lossy(&out.stdout).trim().to_string()
                }
            };
            assert_eq!(rendered, local_timestamp(t));
        }
    }
}
