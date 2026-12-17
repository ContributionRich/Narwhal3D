//! Chooses between the packaged and the host C++ runtime for the modeling runtime.
//!
//! A release ships libstdc++/libgcc_s in `lib/cxx` (narwhal3d.sh puts it first on
//! `LD_LIBRARY_PATH` and names it in `NARWHAL3D_BUNDLED_CXX_DIR`). When the host's
//! libstdc++ is NEWER, the host's graphics driver may need it (an older libstdc++
//! loaded first would make the driver fail to load), so the runtime gets the host
//! pair instead: the usual AppImage rule. The comparison reads the libraries'
//! `GLIBCXX_3.4.N` version definitions directly; no host program is run.
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
};

pub const BUNDLED_CXX_ENV: &str = "NARWHAL3D_BUNDLED_CXX_DIR";
/// Where distributions install the x86_64 libstdc++ (Fedora/RHEL, Debian/Ubuntu,
/// Arch/openSUSE).
pub const HOST_DIRS: [&str; 5] = [
    "/usr/lib64",
    "/lib64",
    "/usr/lib/x86_64-linux-gnu",
    "/lib/x86_64-linux-gnu",
    "/usr/lib",
];

/// Highest `GLIBCXX_3.4.N` (N) defined in a libstdc++ image.
pub fn glibcxx_level(bytes: &[u8]) -> Option<u32> {
    let needle = b"GLIBCXX_3.4.";
    let mut best = None;
    let mut i = 0;
    while i + needle.len() < bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let digits: String = bytes[i + needle.len()..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .map(|b| *b as char)
                .collect();
            if let Ok(n) = digits.parse::<u32>() {
                best = best.max(Some(n));
            }
            i += needle.len();
        } else {
            i += 1;
        }
    }
    best
}

fn level_of(path: &Path) -> Option<u32> {
    std::fs::read(path).ok().and_then(|b| glibcxx_level(&b))
}

/// `Some(host_dir)` when a host libstdc++ is newer than the bundled one.
pub fn newer_host(bundled: &Path, host_dirs: &[PathBuf]) -> Option<PathBuf> {
    let ours = level_of(&bundled.join("libstdc++.so.6"))?;
    host_dirs
        .iter()
        .filter_map(|d| level_of(&d.join("libstdc++.so.6")).map(|l| (l, d)))
        .max_by_key(|(l, _)| *l)
        .filter(|(l, _)| *l > ours)
        .map(|(_, d)| d.clone())
}

/// `LD_LIBRARY_PATH` with `dir` removed.
pub fn without(path: &OsString, dir: &Path) -> OsString {
    let kept: Vec<PathBuf> = std::env::split_paths(path).filter(|p| p != dir).collect();
    std::env::join_paths(kept).unwrap_or_default()
}

/// Applies the choice to a child command. Returns the decision for diagnostics.
pub fn configure(command: &mut Command) -> &'static str {
    let bundled = std::env::var_os(BUNDLED_CXX_ENV).map(PathBuf::from);
    let hosts: Vec<PathBuf> = HOST_DIRS.iter().map(PathBuf::from).collect();
    configure_with(command, bundled, &hosts, cfg!(target_os = "linux"))
}

fn configure_with(
    command: &mut Command,
    bundled: Option<PathBuf>,
    hosts: &[PathBuf],
    linux: bool,
) -> &'static str {
    let Some(bundled) = bundled else {
        return "unbundled";
    };
    // The host folders above are Linux library folders; elsewhere this choice
    // has no implementation and must not touch the child environment.
    if !linux {
        return "unsupported-platform";
    }
    if newer_host(&bundled, hosts).is_none() {
        command.env("NARWHAL3D_CXX_RUNTIME", "bundled");
        return "bundled";
    }
    let path = std::env::var_os("LD_LIBRARY_PATH").unwrap_or_default();
    command.env("LD_LIBRARY_PATH", without(&path, &bundled));
    command.env("NARWHAL3D_CXX_RUNTIME", "host");
    "host"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lib(dir: &Path, levels: &[u32]) {
        std::fs::create_dir_all(dir).unwrap();
        let mut bytes = b"\x7fELF".to_vec();
        for l in levels {
            bytes.extend(format!("GLIBCXX_3.4.{l}\0").as_bytes());
        }
        std::fs::write(dir.join("libstdc++.so.6"), bytes).unwrap();
    }

    #[test]
    fn other_platforms_leave_the_child_environment_alone() {
        let mut command = Command::new("true");
        let bundled = Some(PathBuf::from("/nonexistent-bundle"));
        let got = configure_with(&mut command, bundled.clone(), &[], false);
        assert_eq!(got, "unsupported-platform");
        assert_eq!(command.get_envs().count(), 0);
        assert_eq!(configure_with(&mut command, bundled, &[], true), "bundled");
    }

    #[test]
    fn host_wins_only_when_strictly_newer() {
        let base = std::env::temp_dir().join(format!("nw-cxx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (ours, old, same, new) = (
            base.join("ours"),
            base.join("old"),
            base.join("same"),
            base.join("new"),
        );
        lib(&ours, &[9, 30, 35]);
        lib(&old, &[29]);
        lib(&same, &[35]);
        lib(&new, &[34, 36]);
        assert_eq!(newer_host(&ours, &[old.clone(), same.clone()]), None);
        assert_eq!(
            newer_host(&ours, &[old.clone(), new.clone(), same]),
            Some(new)
        );
        assert_eq!(newer_host(&ours, &[base.join("absent")]), None);
        assert_eq!(glibcxx_level(b"GLIBCXX_3.4.9\0GLIBCXX_3.4.10\0"), Some(10));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn dropping_the_bundled_dir_keeps_the_rest_in_order() {
        let path = OsString::from("/app/lib/cxx:/app/lib:/app/occt");
        assert_eq!(
            without(&path, Path::new("/app/lib/cxx")),
            "/app/lib:/app/occt"
        );
    }
}
