// SPDX-License-Identifier: GPL-3.0-or-later
//! What the Start-menu shortcut and the `.3dm` association start.
//!
//! The exact portable release (`windows-release assemble-exact`, native/source_tools
//! `windows_exact.rs`) is started through its welcome launcher, exactly as its
//! `Narwhal3D.cmd` does: `app\runtime\windows-x86_64\bin\narwhal-welcome.exe --launch --root
//! app -- FILE`, plus `--package-format windows-setup` so the update check knows it is an
//! installed copy. The launcher runs the host's preflight and then supervises the host, so
//! the installer never points at `narwhal-host.exe` directly for that layout. The older
//! host bundle (native/narwhal_host_bundle) has `narwhal-host.exe` at its root and is
//! started directly.
use std::path::{Path, PathBuf};

/// The welcome launcher inside an exact release payload, `/`-separated.
pub const WELCOME: &str = "app/runtime/windows-x86_64/bin/narwhal-welcome.exe";
/// Tells the welcome this copy was installed by Setup (`NARWHAL3D_PACKAGE_FORMAT`), so its
/// update check offers the installer and never rewrites the folder in place.
pub const PACKAGE_FORMAT: &str = "windows-setup";
/// The host at the root of the older host bundle.
pub const BUNDLE_HOST: &str = "narwhal-host.exe";

#[derive(Debug, PartialEq)]
pub struct Launch {
    /// The program the shortcut and the association start.
    pub exe: PathBuf,
    /// Its arguments before the document (Windows quoting), empty for none.
    pub args: String,
    /// The shortcut's working folder.
    pub dir: PathBuf,
}

fn join(folder: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(folder.to_path_buf(), |p, c| p.join(c))
}

/// The launch target for a payload installed in `folder`; refuses a payload that has
/// neither layout (nothing would start).
pub fn for_payload(folder: &Path, files: &[&str]) -> Result<Launch, String> {
    if files.contains(&WELCOME) {
        let exe = join(folder, WELCOME);
        let root = folder.join("app");
        Ok(Launch {
            dir: exe.parent().unwrap_or(folder).to_path_buf(),
            args: format!(
                "--launch --root \"{}\" --package-format {PACKAGE_FORMAT}",
                root.display()
            ),
            exe,
        })
    } else if files.contains(&BUNDLE_HOST) {
        Ok(Launch {
            exe: folder.join(BUNDLE_HOST),
            args: String::new(),
            dir: folder.to_path_buf(),
        })
    } else {
        Err(format!(
            "this setup's payload has neither {WELCOME} nor {BUNDLE_HOST}"
        ))
    }
}

impl Launch {
    /// The `shell\open\command` value: the welcome takes the document after `--`.
    pub fn open_command(&self) -> String {
        if self.args.is_empty() {
            format!("\"{}\" \"%1\"", self.exe.display())
        } else {
            format!("\"{}\" {} -- \"%1\"", self.exe.display(), self.args)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exact_release_starts_through_the_welcome_launcher() {
        let f = Path::new("F");
        let l = for_payload(
            f,
            &[
                "Narwhal3D.cmd",
                WELCOME,
                "app/runtime/windows-x86_64/bin/narwhal-host.exe",
            ],
        )
        .unwrap();
        let exe = f
            .join("app")
            .join("runtime")
            .join("windows-x86_64")
            .join("bin")
            .join("narwhal-welcome.exe");
        assert_eq!(l.exe, exe);
        assert_eq!(
            l.args,
            format!(
                "--launch --root \"{}\" --package-format windows-setup",
                f.join("app").display()
            )
        );
        assert_eq!(l.dir, exe.parent().unwrap());
        assert_eq!(
            l.open_command(),
            format!(
                "\"{}\" --launch --root \"{}\" --package-format windows-setup -- \"%1\"",
                exe.display(),
                f.join("app").display()
            )
        );
    }

    #[test]
    fn the_host_bundle_starts_its_root_host_and_nothing_else_is_refused() {
        let f = Path::new("F");
        let l = for_payload(f, &[BUNDLE_HOST, "x.dll"]).unwrap();
        assert_eq!(l.exe, f.join(BUNDLE_HOST));
        assert_eq!(l.args, "");
        assert_eq!(
            l.open_command(),
            format!("\"{}\" \"%1\"", f.join(BUNDLE_HOST).display())
        );
        // An exact payload never falls back to a host when the welcome is present.
        let both = for_payload(f, &[BUNDLE_HOST, WELCOME]).unwrap();
        assert!(both.exe.ends_with("narwhal-welcome.exe"));
        assert!(for_payload(f, &["readme.txt"]).is_err());
    }
}
