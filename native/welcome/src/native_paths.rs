//! Native component resolution for a source or packaged tree, shared by the
//! launchers. Prints the same `NAME=value` lines the launcher test mode reports.
use narwhal_platform_host::Os;
use std::path::{Path, PathBuf};

/// Library environment variable, file stem and crate folder.
pub const LIBRARIES: [(&str, &str, &str); 5] = [
    ("NARWHAL_PURE_CORE", "narwhal_pure_core", "pure_core"),
    (
        "NARWHAL_SELECTION_CORE",
        "narwhal_selection_core",
        "selection_core",
    ),
    ("NARWHAL_CDR_CORE", "narwhal_cdr_core", "cdr_core"),
    (
        "NARWHAL_GEOMETRY_CORE",
        "narwhal_geometry_core",
        "geometry_core",
    ),
    (
        "NARWHAL_PLATFORM_CORE",
        "narwhal_platform_core",
        "platform_core",
    ),
];

/// Rust target triple a source build of this platform/arch uses, if any.
pub fn native_target(platform: &str, arch: &str) -> Option<&'static str> {
    match (platform, arch) {
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("linux", "arm64") => Some("aarch64-unknown-linux-gnu"),
        ("windows", "x86_64") => Some("x86_64-pc-windows-msvc"),
        _ => None,
    }
}

/// Shared-library file name; platforms without an implementation use the
/// Linux form, as the launcher always has.
pub fn library_file(platform: &str, stem: &str) -> String {
    let os = if platform == "windows" {
        Os::Windows
    } else {
        Os::Linux
    };
    os.shared_library_name(stem)
}

/// First existing candidate, in launcher precedence order.
pub fn find_library(
    root: &Path,
    platform: &str,
    arch: &str,
    stem: &str,
    krate: &str,
) -> Option<PathBuf> {
    let file = library_file(platform, stem);
    let mut candidates = vec![
        root.join("narwhal3d/native").join(&file),
        root.join(format!("runtime/{platform}-{arch}/bin"))
            .join(&file),
    ];
    if let Some(target) = native_target(platform, arch) {
        candidates.push(
            root.join(format!("native/{krate}/target/{target}/release"))
                .join(&file),
        );
    }
    candidates.push(
        root.join(format!("native/{krate}/target/release"))
            .join(&file),
    );
    candidates.into_iter().find(|path| path.is_file())
}

/// The `NAME=value` lines for every native library: a found file wins,
/// otherwise the inherited value (possibly empty) is kept.
pub fn library_lines(
    root: &Path,
    platform: &str,
    arch: &str,
    env: impl Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    LIBRARIES
        .iter()
        .map(|(name, stem, krate)| {
            let value = find_library(root, platform, arch, stem, krate)
                .map(|path| path.to_string_lossy().into_owned())
                .or_else(|| env(name))
                .unwrap_or_default();
            ((*name).to_string(), value)
        })
        .collect()
}

/// Message (and exit status 2) when the exact-save helper is missing.
pub const BREP_WRITER_MISSING: &str = "error: BrepWriterMissing: the exact-save helper \
(brep_writer ONBREP 1) is not available; run scripts/setup_dev_native.sh, or set \
NARWHAL3D_ALLOW_NO_BREP_WRITER=1 to run degraded on purpose";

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
        path.exists()
    }
}

/// The development exact-save helper to export, when nothing is configured.
pub fn dev_brep_writer(
    root: &Path,
    platform: &str,
    arch: &str,
    env: &impl Fn(&str) -> Option<String>,
) -> Option<PathBuf> {
    if env("NARWHAL3D_BREP_WRITER").is_some_and(|v| !v.is_empty()) {
        return None;
    }
    let name = format!("brep_writer-{platform}-{arch}");
    let dev = root
        .join(format!("artifacts/brep-writer/{platform}-{arch}"))
        .join(name);
    executable(&dev).then_some(dev)
}

/// Whether an exact-save helper is available: the configured one, or the
/// helper shipped in the package. `NARWHAL3D_ALLOW_NO_BREP_WRITER` waives it.
pub fn brep_writer_available(
    root: &Path,
    platform: &str,
    arch: &str,
    configured: Option<&str>,
    env: &impl Fn(&str) -> Option<String>,
) -> bool {
    if env("NARWHAL3D_ALLOW_NO_BREP_WRITER").is_some_and(|v| !v.is_empty()) {
        return true;
    }
    let shipped = root.join(format!(
        "narwhal3d/kernel/bin/brep_writer-{platform}-{arch}"
    ));
    configured.is_some_and(|c| !c.is_empty() && executable(Path::new(c)))
        || executable(&shipped)
        || executable(&shipped.with_file_name(format!("brep_writer-{platform}-{arch}.exe")))
}

/// `--native-paths --root R [--platform P --arch A] [--require-brep-writer]
/// [--launch-env]`: print the library lines and the development exact-save
/// helper, if any; with `--launch-env`, then the runtime and its environment
/// (`launch_env::lines`). Platform and arch default to this build's own.
pub fn run(args: &[String]) -> Result<String, String> {
    let mut root = None;
    let mut platform = None;
    let mut arch = None;
    let mut require_brep_writer = false;
    let mut launch_env = false;
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        if flag == "--require-brep-writer" {
            require_brep_writer = true;
            continue;
        }
        if flag == "--launch-env" {
            launch_env = true;
            continue;
        }
        let value = rest.next().ok_or(format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--root" => root = Some(PathBuf::from(value)),
            "--platform" => platform = Some(value.clone()),
            "--arch" => arch = Some(value.clone()),
            other => return Err(format!("unknown option {other}")),
        }
    }
    let root = root.ok_or("--root is required")?;
    let (platform, arch) = match (platform, arch) {
        (Some(p), Some(a)) => (p, a),
        (None, None) => {
            let (p, a) = crate::launch_env::host_platform()?;
            (p.to_string(), a.to_string())
        }
        _ => return Err("--platform and --arch go together".into()),
    };
    let env = |k: &str| std::env::var(k).ok();
    let mut lines = library_lines(&root, &platform, &arch, env);
    let dev = dev_brep_writer(&root, &platform, &arch, &env);
    let configured = dev
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .or_else(|| env("NARWHAL3D_BREP_WRITER"));
    if require_brep_writer
        && !brep_writer_available(&root, &platform, &arch, configured.as_deref(), &env)
    {
        return Err(BREP_WRITER_MISSING.to_string());
    }
    if let Some(dev) = dev {
        lines.push((
            "NARWHAL3D_BREP_WRITER".into(),
            dev.to_string_lossy().into_owned(),
        ));
    }
    if launch_env {
        lines.extend(crate::launch_env::lines(&root, &platform, &arch, env));
    }
    Ok(lines.iter().map(|(k, v)| format!("{k}={v}\n")).collect())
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
        let dir =
            std::env::temp_dir().join(format!("nw-native-paths-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Tree(dir)
    }
    fn put(path: PathBuf) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"x").unwrap();
        path
    }

    fn exec(path: PathBuf) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        put(path.clone());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn brep_writer_rules() {
        let t = tree("brep");
        let r = &t.0;
        let none = |_: &str| None;
        let dev_path = r.join("artifacts/brep-writer/linux-x86_64/brep_writer-linux-x86_64");
        put(dev_path.clone());
        assert_eq!(
            dev_brep_writer(r, "linux", "x86_64", &none),
            None,
            "not executable"
        );
        assert!(!brep_writer_available(r, "linux", "x86_64", None, &none));
        exec(dev_path.clone());
        assert_eq!(
            dev_brep_writer(r, "linux", "x86_64", &none),
            Some(dev_path.clone())
        );
        let set = |k: &str| (k == "NARWHAL3D_BREP_WRITER").then(|| "/custom".to_string());
        assert_eq!(
            dev_brep_writer(r, "linux", "x86_64", &set),
            None,
            "configured wins"
        );
        assert!(brep_writer_available(
            r,
            "linux",
            "x86_64",
            dev_path.to_str(),
            &none
        ));
        assert!(!brep_writer_available(
            r,
            "linux",
            "x86_64",
            Some("/missing"),
            &none
        ));
        let allow = |k: &str| (k == "NARWHAL3D_ALLOW_NO_BREP_WRITER").then(|| "1".to_string());
        assert!(brep_writer_available(
            r,
            "linux",
            "x86_64",
            Some("/missing"),
            &allow
        ));
        exec(r.join("narwhal3d/kernel/bin/brep_writer-linux-x86_64.exe"));
        assert!(brep_writer_available(r, "linux", "x86_64", None, &none));
        assert!(BREP_WRITER_MISSING.ends_with("to run degraded on purpose"));
        assert!(BREP_WRITER_MISSING.contains("available; run scripts"));
    }

    #[test]
    fn names_follow_the_platform() {
        assert_eq!(
            library_file("linux", "narwhal_pure_core"),
            "libnarwhal_pure_core.so"
        );
        assert_eq!(
            library_file("windows", "narwhal_pure_core"),
            "narwhal_pure_core.dll"
        );
        assert_eq!(
            library_file("other", "narwhal_pure_core"),
            "libnarwhal_pure_core.so"
        );
        assert_eq!(
            native_target("linux", "arm64"),
            Some("aarch64-unknown-linux-gnu")
        );
        assert_eq!(native_target("other", "x86_64"), None);
    }

    #[test]
    fn precedence_is_adjacent_runtime_target_then_release() {
        let t = tree("order");
        let r = &t.0;
        let find = || find_library(r, "linux", "x86_64", "narwhal_pure_core", "pure_core");
        assert_eq!(find(), None);
        let release = put(r.join("native/pure_core/target/release/libnarwhal_pure_core.so"));
        assert_eq!(find(), Some(release));
        let triple = put(r.join(
            "native/pure_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_pure_core.so",
        ));
        assert_eq!(find(), Some(triple));
        let runtime = put(r.join("runtime/linux-x86_64/bin/libnarwhal_pure_core.so"));
        assert_eq!(find(), Some(runtime));
        let adjacent = put(r.join("narwhal3d/native/libnarwhal_pure_core.so"));
        assert_eq!(find(), Some(adjacent));
    }

    #[test]
    fn a_directory_is_not_a_library_and_unknown_targets_skip_the_triple_folder() {
        let t = tree("dir");
        let r = &t.0;
        fs::create_dir_all(r.join("narwhal3d/native/libnarwhal_cdr_core.so")).unwrap();
        put(r.join(
            "native/cdr_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_cdr_core.so",
        ));
        assert_eq!(
            find_library(r, "linux", "riscv", "narwhal_cdr_core", "cdr_core"),
            None
        );
    }

    #[test]
    fn missing_libraries_keep_the_inherited_value() {
        let t = tree("env");
        let r = &t.0;
        let found = put(r.join("narwhal3d/native/narwhal_selection_core.dll"));
        let lines = library_lines(r, "windows", "x86_64", |k| {
            (k == "NARWHAL_CDR_CORE" || k == "NARWHAL_SELECTION_CORE")
                .then(|| "/inherited".to_string())
        });
        let get = |n: &str| lines.iter().find(|(k, _)| k == n).unwrap().1.clone();
        assert_eq!(get("NARWHAL_SELECTION_CORE"), found.to_string_lossy());
        assert_eq!(get("NARWHAL_CDR_CORE"), "/inherited");
        assert_eq!(get("NARWHAL_PURE_CORE"), "");
        assert_eq!(lines.len(), 5);
    }

    #[test]
    fn launch_env_lines_follow_the_libraries_only_on_request() {
        let t = tree("launch env");
        let r = t.0.to_str().unwrap();
        let base = ["--root", r, "--platform", "linux", "--arch", "x86_64"];
        let args = |extra: &[&str]| -> Vec<String> {
            base.iter().chain(extra).map(|s| s.to_string()).collect()
        };
        let plain = run(&args(&[])).unwrap();
        assert!(!plain.contains("BLENDER="), "{plain}");
        let full = run(&args(&["--launch-env"])).unwrap();
        assert!(full.starts_with(&plain), "{full}");
        assert_eq!(
            &full[plain.len()..],
            format!(
                "BLENDER={r}/tools/blender-5.2.2-linux-x64/blender\n\
                 OCCT_LIBRARY_DIR={r}/tools/blender-5.2.2-linux-x64/{}\n",
                crate::launch_env::OCCT_LIB_RELATIVE
            )
        );
        // Platform facts default to this build's own; half a pair is refused.
        let host: Vec<String> = ["--root", r].iter().map(|s| s.to_string()).collect();
        assert_eq!(run(&host).unwrap(), plain);
        let half: Vec<String> = ["--root", r, "--arch", "x86_64"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(run(&half).is_err());
    }
}
