//! Native startup entry policy for Narwhal 3D (issue #218, blocker A6).
//!
//! The welcome supervisor is the startup entry on every package. This crate holds the
//! steps that do not need the embedded interpreter. They run before the runtime starts:
//!
//! * [`admission::admit_required`]: find and load the required native cores, then check
//!   their ABI and exports. This runs before any Python preflight.
//! * [`launch_file`]: choose the document named on the command line.
//! * [`configure_runtime`]: build the runtime command line and environment. The resolved
//!   document goes in [`ENV_OPEN`] and [`ENV_PROTOCOL`] marks the hand-over.
//!
//! * [`request`]: the welcome's request vocabulary; [`request::ENV_UNITS`] hands the
//!   admitted units to the bootstrap bridge.
//!
//! `launch/bootstrap.py` reads only those variables. It never parses the runtime's
//! argument list. See `docs/NATIVE_STARTUP.md`.

pub mod admission;
#[cfg(any(test, feature = "test-fixtures"))]
pub mod fixtures;
pub mod pe;
pub mod recent_files;
pub mod request;
pub mod windows_packaging;
#[cfg(test)]
mod windows_qualification;

use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

/// Version of the entry-to-bootstrap hand-over. The bootstrap opens a launch file only
/// when this exact value is present.
pub const PROTOCOL: &str = "1";
pub const ENV_PROTOCOL: &str = "NARWHAL3D_STARTUP_PROTOCOL";
/// Absolute path of the document to open after the layout is ready. Unset when none.
pub const ENV_OPEN: &str = "NARWHAL3D_STARTUP_OPEN";
/// Height in pixels of the patched runtime's status strip. The patched runtime reads it.
pub const STATUSBAR_HEIGHT: &str = "37";

/// The document to open at launch, or `None`.
///
/// `forwarded` holds only the application's own arguments: everything the launcher put
/// after the runtime's `--`. Each argument is tried in order. Empty arguments are skipped.
/// A leading `~` expands to `home`, and a relative path is joined to `cwd` and normalized
/// lexically. The first result that is an existing regular file wins (symlinks are
/// followed). Options such as `--install`, missing paths and directories are ignored, so a
/// stale shortcut starts an empty session instead of failing. The file type is not judged
/// here: the `Open` command reports unsupported input itself.
pub fn launch_file(forwarded: &[OsString], cwd: &Path, home: Option<&Path>) -> Option<PathBuf> {
    forwarded
        .iter()
        .filter(|arg| !arg.is_empty())
        .map(|arg| absolute(&expand_user(arg, home), cwd))
        .find(|path| std::fs::metadata(path).is_ok_and(|meta| meta.is_file()))
}

fn expand_user(arg: &OsStr, home: Option<&Path>) -> PathBuf {
    let path = Path::new(arg);
    let Some(home) = home else {
        return path.to_path_buf();
    };
    let mut components = path.components();
    match components.next() {
        // Only the current user's `~` is expanded; `~name` stays literal.
        Some(Component::Normal(first)) if first == "~" => home.join(components.as_path()),
        _ => path.to_path_buf(),
    }
}

fn absolute(path: &Path, cwd: &Path) -> PathBuf {
    let joined = cwd.join(path);
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            // Lexical, like the previous `os.path.abspath`; popping at the root is a no-op.
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The user's home directory, used only for `~` expansion of launch arguments.
pub fn home_dir() -> Option<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Add the runtime arguments and environment for one application start.
///
/// The arguments are `--factory-startup --python <bootstrap> -- <forwarded>`. The
/// forwarded arguments are kept after `--` for diagnostics only: the bootstrap does not
/// read them. The environment arms the first-presentation gate and clears readiness,
/// watchdog and launch-file values inherited from a parent. It sets the status-strip
/// height and the hand-over protocol, and sets [`ENV_OPEN`] only when `open` is given.
pub fn configure_runtime(
    command: &mut Command,
    bootstrap: &Path,
    forwarded: &[OsString],
    open: Option<&Path>,
) {
    command
        .arg("--factory-startup")
        .arg("--python")
        .arg(bootstrap)
        .arg("--")
        .args(forwarded)
        .env("NARWHAL3D_DEFER_FIRST_PRESENT", "1")
        .env("NARWHAL3D_STATUSBAR_HEIGHT", STATUSBAR_HEIGHT)
        .env_remove("NARWHAL3D_UI_READY")
        .env_remove("NARWHAL3D_PRESENT_WATCHDOG")
        .env(ENV_PROTOCOL, PROTOCOL)
        .env(request::ENV_UNITS, request::units_value());
    match open {
        Some(path) => command.env(ENV_OPEN, path),
        None => command.env_remove(ENV_OPEN),
    };
}

/// The application root that holds `launch/bootstrap.py` and the `narwhal3d` package.
pub fn application_root(bootstrap: &Path) -> Option<&Path> {
    bootstrap.parent()?.parent()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scratch(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "narwhal-startup-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn args(values: &[&OsStr]) -> Vec<OsString> {
        values.iter().map(|value| value.to_os_string()).collect()
    }

    #[test]
    fn launch_file_keeps_the_previous_argument_rules() {
        let root = scratch("args");
        let spaced = root.join("sample model.3dm");
        fs::write(&spaced, b"3D Geometry File Format ").unwrap();
        let nested = root.join("nested");
        fs::create_dir(&nested).unwrap();
        let none: Option<&Path> = None;

        // A path with spaces is one argument and stays intact.
        assert_eq!(
            launch_file(&args(&[spaced.as_os_str()]), &root, none),
            Some(spaced.clone())
        );
        assert_eq!(launch_file(&[], &root, none), None);
        // An option is skipped and the file after it is still found.
        assert_eq!(
            launch_file(
                &args(&["--install".as_ref(), spaced.as_os_str()]),
                &root,
                none
            ),
            Some(spaced.clone())
        );
        // Missing files and directories are ignored: an empty session, not a failure.
        let missing = root.join("missing.3dm");
        assert_eq!(
            launch_file(&args(&[missing.as_os_str()]), &root, none),
            None
        );
        assert_eq!(launch_file(&args(&[root.as_os_str()]), &root, none), None);
        // Empty arguments are skipped rather than resolving to the launch directory.
        assert_eq!(
            launch_file(&args(&["".as_ref(), spaced.as_os_str()]), &root, none),
            Some(spaced.clone())
        );
        // Relative paths, `.` and `..` come back absolute and normalized.
        assert_eq!(
            launch_file(&args(&["sample model.3dm".as_ref()]), &root, none),
            Some(spaced.clone())
        );
        assert_eq!(
            launch_file(
                &args(&["nested/../././sample model.3dm".as_ref()]),
                &nested.join(".."),
                none
            ),
            Some(spaced.clone())
        );
        // The FIRST existing file wins.
        let second = root.join("second.3dm");
        fs::write(&second, b"x").unwrap();
        assert_eq!(
            launch_file(
                &args(&[second.as_os_str(), spaced.as_os_str()]),
                &root,
                none
            ),
            Some(second.clone())
        );
        // `~` expands to the given home; `~name` stays literal.
        assert_eq!(
            launch_file(
                &args(&["~/sample model.3dm".as_ref()]),
                Path::new("/"),
                Some(&root)
            ),
            Some(spaced.clone())
        );
        assert_eq!(
            launch_file(&args(&["~other/x.3dm".as_ref()]), &root, Some(&root)),
            None
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn launch_file_follows_symlinks_and_preserves_non_utf8_names() {
        use std::os::unix::ffi::OsStrExt;
        let root = scratch("unix");
        let raw = root.join(OsStr::from_bytes(b"caf\xe9.3dm"));
        fs::write(&raw, b"x").unwrap();
        let link = root.join("link.3dm");
        std::os::unix::fs::symlink(&raw, &link).unwrap();
        assert_eq!(
            launch_file(&[raw.clone().into_os_string()], &root, None),
            Some(raw.clone())
        );
        assert_eq!(
            launch_file(&[link.clone().into_os_string()], &root, None),
            Some(link)
        );
        fs::remove_dir_all(root).unwrap();
    }

    fn environment(command: &Command) -> Vec<(String, Option<String>)> {
        let mut values: Vec<_> = command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|value| value.to_string_lossy().into_owned()),
                )
            })
            .collect();
        values.sort();
        values
    }

    #[test]
    fn runtime_command_carries_the_hand_over_and_clears_inherited_state() {
        let bootstrap = Path::new("/app/launch/bootstrap.py");
        let forwarded = vec![OsString::from("--install"), OsString::from("a b.3dm")];
        let mut command = Command::new("/runtime");
        configure_runtime(
            &mut command,
            bootstrap,
            &forwarded,
            Some(Path::new("/m/a b.3dm")),
        );
        let arguments: Vec<_> = command.get_args().collect();
        assert_eq!(
            arguments,
            [
                "--factory-startup",
                "--python",
                "/app/launch/bootstrap.py",
                "--",
                "--install",
                "a b.3dm"
            ]
            .map(OsStr::new)
        );
        let some = |value: &str| Some(value.to_owned());
        assert_eq!(
            environment(&command),
            vec![
                ("NARWHAL3D_DEFER_FIRST_PRESENT".into(), some("1")),
                ("NARWHAL3D_PRESENT_WATCHDOG".into(), None),
                ("NARWHAL3D_STARTUP_OPEN".into(), some("/m/a b.3dm")),
                ("NARWHAL3D_STARTUP_PROTOCOL".into(), some("1")),
                ("NARWHAL3D_STATUSBAR_HEIGHT".into(), some("37")),
                ("NARWHAL3D_UI_READY".into(), None),
                (
                    "NARWHAL3D_WELCOME_UNITS".into(),
                    some("Millimeters,Centimeters,Meters,Inches,Feet")
                ),
            ]
        );
        // No launch file: an inherited value must not leak into the runtime.
        let mut command = Command::new("/runtime");
        configure_runtime(&mut command, bootstrap, &[], None);
        assert!(environment(&command).contains(&("NARWHAL3D_STARTUP_OPEN".into(), None)));
    }

    #[test]
    fn application_root_is_two_levels_above_the_bootstrap() {
        assert_eq!(
            application_root(Path::new("/opt/app/launch/bootstrap.py")),
            Some(Path::new("/opt/app"))
        );
    }
}
