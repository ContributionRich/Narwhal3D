// SPDX-License-Identifier: GPL-3.0-or-later
//! Data and helper programs of a packaged (installed) host, found from the running
//! executable rather than the build machine's source tree.
//!
//! MEASURED (first 0.5.0 AppImage dry run): the host searched only
//! `env!("CARGO_MANIFEST_DIR")/../..`, a path on the build machine, so the packaged app
//! drew every toolbar button without its icon and found no library engine. A package
//! places the host at `<root>/runtime/<platform>/bin/narwhal-host` with the components
//! beside it and the icons at `<root>/narwhal3d/icons`.
use std::path::{Path, PathBuf};

/// How many folders above the executable's own folder are searched (bin -> platform ->
/// runtime -> root).
const LEVELS: usize = 4;

/// `<ancestor>/rel` for the executable's folder and its ancestors, nearest first.
pub fn beside_exe(exe: &Path, rel: &Path) -> Vec<PathBuf> {
    exe.ancestors()
        .skip(1)
        .take(LEVELS)
        .map(|d| d.join(rel))
        .collect()
}

/// The toolbar icon folder: `NARWHAL_ICONS_DIR`, else the packaged `narwhal3d/icons`
/// above the executable (a macOS app keeps it in `Contents/Resources`, beside
/// `Contents/MacOS`), else the source tree's (development builds).
///
/// MEASURED (0.5.0 DMGs): the app shipped no icon folder and the host fell back to the
/// build machine's path, so every toolbar button drew without its icon.
pub fn icons_dir(env: Option<std::ffi::OsString>, exe: Option<&Path>, source: &Path) -> PathBuf {
    if let Some(dir) = env {
        return PathBuf::from(dir);
    }
    exe.into_iter()
        .flat_map(|e| {
            beside_exe(e, Path::new("narwhal3d/icons"))
                .into_iter()
                .chain(beside_exe(e, Path::new("Resources/narwhal3d/icons")))
        })
        .find(|d| d.is_dir())
        .unwrap_or_else(|| source.join("narwhal3d/icons"))
}

/// A helper program packaged beside the executable (`narwhal-library-core`, ...).
pub fn sibling(exe: Option<&Path>, name: &str) -> Option<PathBuf> {
    exe?.parent().map(|d| d.join(name)).filter(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn packaged_icons_and_helpers_are_found_from_the_executable() {
        let root = std::env::temp_dir().join(format!("nw-packaged-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let bin = root.join("runtime/linux-x86_64/bin");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(root.join("narwhal3d/icons")).unwrap();
        fs::write(bin.join("narwhal-library-core"), b"").unwrap();
        let exe = bin.join("narwhal-host");
        let source = Path::new("/build/machine/repo");
        assert_eq!(
            icons_dir(None, Some(&exe), source),
            root.join("narwhal3d/icons")
        );
        assert_eq!(
            sibling(Some(&exe), "narwhal-library-core"),
            Some(bin.join("narwhal-library-core"))
        );
        assert_eq!(sibling(Some(&exe), "narwhal-missing"), None);
        // The environment override wins; with no packaged folder, the source tree is used.
        assert_eq!(
            icons_dir(Some("/x".into()), Some(&exe), source),
            PathBuf::from("/x")
        );
        fs::remove_dir_all(root.join("narwhal3d")).unwrap();
        assert_eq!(
            icons_dir(None, Some(&exe), source),
            source.join("narwhal3d/icons")
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn macos_app_icons_are_found_in_contents_resources() {
        let root = std::env::temp_dir().join(format!("nw-packaged-mac-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let contents = root.join("Narwhal 3D.app/Contents");
        fs::create_dir_all(contents.join("MacOS")).unwrap();
        fs::create_dir_all(contents.join("Resources/narwhal3d/icons")).unwrap();
        let exe = contents.join("MacOS/narwhal-host");
        let source = Path::new("/build/machine/repo");
        assert_eq!(
            icons_dir(None, Some(&exe), source),
            contents.join("Resources/narwhal3d/icons")
        );
        fs::remove_dir_all(&root).unwrap();
    }
}
