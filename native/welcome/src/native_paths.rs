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

/// `--native-paths --root R --platform P --arch A`: print the library lines.
pub fn run(args: &[String]) -> Result<String, String> {
    let mut root = None;
    let mut platform = None;
    let mut arch = None;
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        let value = rest.next().ok_or(format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--root" => root = Some(PathBuf::from(value)),
            "--platform" => platform = Some(value.clone()),
            "--arch" => arch = Some(value.clone()),
            other => return Err(format!("unknown option {other}")),
        }
    }
    let root = root.ok_or("--root is required")?;
    let platform = platform.ok_or("--platform is required")?;
    let arch = arch.ok_or("--arch is required")?;
    let lines = library_lines(&root, &platform, &arch, |k| std::env::var(k).ok());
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
}
