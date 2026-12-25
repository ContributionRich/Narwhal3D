//! Runtime choice and the process environment for a source or packaged tree.
//!
//! The launcher applies these lines before the native preflight and the runtime
//! start, so both see the same environment: the replacing library search path
//! (the native host's exact OCCT, bundled `lib/`, packaged `lib/cxx`),
//! the bundled C++ folder, and the runtime `bin/` with its document core.
use std::path::{Path, PathBuf};

/// Exact OCCT toolkits of a packaged release, beside the packaged native host
/// (`runtime/<platform>-<arch>/lib/occt`, the `narwhal_host_bundle` layout).
pub const PACKAGED_OCCT_RELATIVE: &str = "lib/occt";
/// Development tree: the patched OCCT staged with narwhal-host by
/// `scripts/setup_dev_native.sh` (`artifacts/narwhal_host/<platform>-<arch>/occt`).
pub const STAGED_HOST_RELATIVE: &str = "artifacts/narwhal_host";
/// Packaged C/C++ runtime libraries; must match linux_release::release_library_path.
pub const BUNDLED_LIB_RELATIVE: &str = "lib";
pub const BUNDLED_CXX_RELATIVE: &str = "lib/cxx";

/// Platform and architecture names this build runs on (`linux`/`macos`/
/// `windows`, `x86_64`/`arm64`), from the platform layer. Other systems are
/// refused.
pub fn host_platform() -> Result<(&'static str, &'static str), String> {
    let os = narwhal_platform_host::Os::current().map_err(|e| e.to_string())?;
    let platform = match os {
        narwhal_platform_host::Os::Linux => "linux",
        narwhal_platform_host::Os::Macos => "macos",
        narwhal_platform_host::Os::Windows => "windows",
    };
    Ok((platform, arch_name(std::env::consts::ARCH)))
}

/// Launcher architecture name for a Rust target architecture.
pub fn arch_name(rust_arch: &'static str) -> &'static str {
    match rust_arch {
        "aarch64" => "arm64",
        other => other,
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

/// The exact OCCT folder: the packaged one when it exists, else the development
/// one staged with narwhal-host (reported even when absent, so a launcher can name it).
pub fn occt_dir(root: &Path, platform: &str, arch: &str) -> PathBuf {
    let packaged = root
        .join(format!("runtime/{platform}-{arch}"))
        .join(PACKAGED_OCCT_RELATIVE);
    if packaged.is_dir() {
        packaged
    } else {
        root.join(STAGED_HOST_RELATIVE)
            .join(format!("{platform}-{arch}"))
            .join("occt")
    }
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Ordered `NAME=value` assignments. `OCCT_LIBRARY_DIR` is a launcher value; the
/// others are exported. Nothing is emitted for a value left inherited.
pub fn lines(
    root: &Path,
    platform: &str,
    arch: &str,
    env: impl Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if platform == "linux" {
        let occt = occt_dir(root, platform, arch);
        out.push(("OCCT_LIBRARY_DIR".into(), text(&occt)));
        // Deliberately replace, rather than append, inherited host lookup paths.
        if occt.is_dir() {
            let mut path = text(&occt);
            let lib = root.join(BUNDLED_LIB_RELATIVE);
            if lib.is_dir() {
                path = format!("{}:{path}", text(&lib));
            }
            let cxx = root.join(BUNDLED_CXX_RELATIVE);
            let cxx_dir = cxx.is_dir();
            if cxx_dir {
                path = format!("{}:{path}", text(&cxx));
            }
            out.push(("LD_LIBRARY_PATH".into(), path));
            if cxx_dir {
                out.push((crate::cxx_runtime::BUNDLED_CXX_ENV.into(), text(&cxx)));
            }
        }
    }
    let bin = root.join(format!("runtime/{platform}-{arch}/bin"));
    if bin.is_dir() {
        let inherited = env("PATH").unwrap_or_default();
        let path = if inherited.is_empty() {
            text(&bin)
        } else {
            format!("{}:{inherited}", text(&bin))
        };
        out.push(("PATH".into(), path));
        let core = if platform == "windows" {
            "narwhal-document-core.exe"
        } else {
            "narwhal-document-core"
        };
        let core = bin.join(core);
        if executable(&core) {
            out.push(("NARWHAL_DOCUMENT_CORE".into(), text(&core)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Tree(PathBuf);
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn tree(name: &str) -> Tree {
        let dir = std::env::temp_dir().join(format!("nw-launch-env {name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Tree(dir)
    }
    fn file(path: PathBuf, mode: u32) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"x").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    }
    fn get(lines: &[(String, String)], name: &str) -> Option<String> {
        lines
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    }
    fn path_env(v: &'static str) -> impl Fn(&str) -> Option<String> {
        move |k| (k == "PATH").then(|| v.to_string())
    }

    #[test]
    fn occt_is_the_packaged_host_folder_else_the_staged_host_folder() {
        let t = tree("occt dir");
        let r = &t.0;
        let staged = r.join("artifacts/narwhal_host/linux-x86_64/occt");
        let packaged = r.join("runtime/linux-x86_64/lib/occt");
        assert_eq!(
            occt_dir(r, "linux", "x86_64"),
            staged,
            "nothing yet: staged path"
        );
        fs::create_dir_all(&staged).unwrap();
        assert_eq!(occt_dir(r, "linux", "x86_64"), staged);
        fs::create_dir_all(&packaged).unwrap();
        assert_eq!(occt_dir(r, "linux", "x86_64"), packaged, "a release wins");
        assert_eq!(
            occt_dir(r, "linux", "arm64"),
            r.join("artifacts/narwhal_host/linux-arm64/occt")
        );
        // No retired application runtime is named, even when one is still on disk.
        file(r.join("tools/blender-patched/blender"), 0o755);
        let l = lines(r, "linux", "x86_64", |_| None);
        assert!(
            l.iter()
                .all(|(k, v)| k != "BLENDER" && !v.contains("tools/")),
            "{l:?}"
        );
    }

    #[test]
    fn library_path_is_cxx_lib_then_the_host_occt() {
        let t = tree("ld path");
        let r = &t.0;
        let occt = r.join("artifacts/narwhal_host/linux-x86_64/occt");
        let lines0 = lines(r, "linux", "x86_64", path_env("/usr/bin"));
        assert_eq!(get(&lines0, "OCCT_LIBRARY_DIR"), Some(text(&occt)));
        assert_eq!(get(&lines0, "LD_LIBRARY_PATH"), None, "no OCCT: inherited");
        fs::create_dir_all(&occt).unwrap();
        fs::create_dir_all(r.join("lib/cxx")).unwrap();
        let all = lines(r, "linux", "x86_64", path_env("/usr/bin"));
        let want = format!(
            "{}:{}:{}",
            text(&r.join(BUNDLED_CXX_RELATIVE)),
            text(&r.join(BUNDLED_LIB_RELATIVE)),
            text(&occt)
        );
        assert_eq!(get(&all, "LD_LIBRARY_PATH"), Some(want));
        assert_eq!(
            get(&all, "NARWHAL3D_BUNDLED_CXX_DIR"),
            Some(text(&r.join("lib/cxx")))
        );
        assert_eq!(
            get(
                &lines(r, "windows", "x86_64", path_env("")),
                "OCCT_LIBRARY_DIR"
            ),
            None
        );
    }

    #[test]
    fn lib_without_cxx_has_no_bundled_cxx_line() {
        let t = tree("lib only");
        let r = &t.0;
        let occt = r.join("runtime/linux-x86_64/lib/occt");
        fs::create_dir_all(&occt).unwrap();
        fs::create_dir_all(r.join("lib")).unwrap();
        let l = lines(r, "linux", "x86_64", path_env("/usr/bin"));
        assert_eq!(
            get(&l, "LD_LIBRARY_PATH"),
            Some(format!("{}:{}", text(&r.join("lib")), text(&occt)))
        );
        assert_eq!(get(&l, "NARWHAL3D_BUNDLED_CXX_DIR"), None);
        // Without lib/, OCCT alone.
        fs::remove_dir_all(r.join("lib")).unwrap();
        assert_eq!(
            get(&lines(r, "linux", "x86_64", |_| None), "LD_LIBRARY_PATH"),
            Some(text(&occt))
        );
    }

    #[test]
    fn runtime_bin_prefixes_path_and_names_an_executable_document_core() {
        let t = tree("bin");
        let r = &t.0;
        let bin = r.join("runtime/linux-x86_64/bin");
        fs::create_dir_all(&bin).unwrap();
        let l = lines(r, "linux", "x86_64", path_env("/usr/bin:/bin"));
        assert_eq!(
            get(&l, "PATH"),
            Some(format!("{}:/usr/bin:/bin", text(&bin)))
        );
        assert_eq!(get(&l, "NARWHAL_DOCUMENT_CORE"), None);
        assert_eq!(
            get(&lines(r, "linux", "x86_64", |_| None), "PATH"),
            Some(text(&bin))
        );
        file(bin.join("narwhal-document-core"), 0o644);
        assert_eq!(
            get(
                &lines(r, "linux", "x86_64", |_| None),
                "NARWHAL_DOCUMENT_CORE"
            ),
            None
        );
        let core = file(bin.join("narwhal-document-core"), 0o755);
        assert_eq!(
            get(
                &lines(r, "linux", "x86_64", |_| None),
                "NARWHAL_DOCUMENT_CORE"
            ),
            Some(text(&core))
        );
        let win = r.join("runtime/windows-x86_64/bin");
        let exe = file(win.join("narwhal-document-core.exe"), 0o755);
        assert_eq!(
            get(
                &lines(r, "windows", "x86_64", |_| None),
                "NARWHAL_DOCUMENT_CORE"
            ),
            Some(text(&exe))
        );
        assert_eq!(get(&lines(r, "linux", "arm64", |_| None), "PATH"), None);
    }

    #[test]
    fn host_platform_names() {
        let (platform, arch) = host_platform().unwrap();
        let expected = if cfg!(target_os = "macos") {
            "macos"
        } else if cfg!(windows) {
            "windows"
        } else {
            "linux"
        };
        assert_eq!(platform, expected);
        assert!(arch == "x86_64" || arch == "arm64", "{arch}");
        assert_eq!(arch_name("aarch64"), "arm64");
        assert_eq!(arch_name("x86_64"), "x86_64");
    }
}
