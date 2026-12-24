//! Runtime choice and the process environment for a source or packaged tree.
//!
//! The launcher applies these lines before the native preflight and the runtime
//! start, so both see the same environment: the application runtime, the
//! replacing library search path (OCCT, bundled `lib/`, packaged `lib/cxx`),
//! the bundled C++ folder, and the runtime `bin/` with its document core.
use std::path::{Path, PathBuf};

/// Patched application runtime, preferred when it is executable.
pub const PATCHED_RUNTIME: &str = "tools/blender-patched/blender";
/// Stock runtime used otherwise.
pub const STOCK_RUNTIME: &str = "tools/blender-5.2.2-linux-x64/blender";
/// OCCT libraries, relative to the chosen runtime's folder.
pub const OCCT_LIB_RELATIVE: &str =
    "5.2/python/lib/python3.13/site-packages/cadquery_ocp_novtk.libs";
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

/// The application runtime: the patched one when executable, else the stock path.
pub fn runtime(root: &Path) -> PathBuf {
    let patched = root.join(PATCHED_RUNTIME);
    if executable(&patched) {
        patched
    } else {
        root.join(STOCK_RUNTIME)
    }
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Ordered `NAME=value` assignments. `BLENDER` and `OCCT_LIBRARY_DIR` are launcher
/// values; the others are exported. Nothing is emitted for a value left inherited.
pub fn lines(
    root: &Path,
    platform: &str,
    arch: &str,
    env: impl Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    let blender = runtime(root);
    let mut out = vec![("BLENDER".to_string(), text(&blender))];
    if platform == "linux" {
        let occt = blender.parent().unwrap_or(root).join(OCCT_LIB_RELATIVE);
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
    fn patched_runtime_only_when_executable() {
        let t = tree("runtime");
        let r = &t.0;
        assert_eq!(runtime(r), r.join(STOCK_RUNTIME));
        file(r.join(PATCHED_RUNTIME), 0o644);
        assert_eq!(runtime(r), r.join(STOCK_RUNTIME));
        file(r.join(PATCHED_RUNTIME), 0o755);
        assert_eq!(runtime(r), r.join(PATCHED_RUNTIME));
    }

    #[test]
    fn library_path_is_cxx_lib_then_occt_of_the_chosen_runtime() {
        let t = tree("ld path");
        let r = &t.0;
        file(r.join(PATCHED_RUNTIME), 0o755);
        let occt = r.join("tools/blender-patched").join(OCCT_LIB_RELATIVE);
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
        // A stock-runtime choice takes the stock OCCT folder.
        fs::remove_file(r.join(PATCHED_RUNTIME)).unwrap();
        let stock = lines(r, "linux", "x86_64", path_env("/usr/bin"));
        assert_eq!(get(&stock, "LD_LIBRARY_PATH"), None);
        assert!(get(&stock, "OCCT_LIBRARY_DIR")
            .unwrap()
            .contains("tools/blender-5.2.2-linux-x64/5.2/"));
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
        let occt = r
            .join("tools/blender-5.2.2-linux-x64")
            .join(OCCT_LIB_RELATIVE);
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
