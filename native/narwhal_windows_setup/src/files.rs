// SPDX-License-Identifier: GPL-3.0-or-later
//! Placing and removing the payload's files under the install folder.
use std::path::Path;

/// Writes every payload file under `folder` and a copy of `setup` as the uninstaller
/// (it carries the same payload, so it knows exactly which files are ours).
pub fn install(folder: &Path, payload: &[(String, &[u8])], setup: &Path) -> Result<(), String> {
    for (rel, bytes) in payload {
        let path = folder.join(rel);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let uninstaller = folder.join(crate::UNINSTALLER);
    if setup != uninstaller {
        std::fs::copy(setup, &uninstaller)
            .map_err(|e| format!("{}: {e}", uninstaller.display()))?;
    }
    Ok(())
}

/// Removes the payload's files (already-missing ones are fine) and then every folder they
/// left empty, deepest first. The install folder itself is left to the caller, which still
/// has the uninstaller running inside it.
pub fn remove(folder: &Path, payload: &[(String, &[u8])]) -> Result<(), String> {
    let mut dirs = std::collections::BTreeSet::new();
    for (rel, _) in payload {
        let path = folder.join(rel);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!(
                    "{}: {e} (is Narwhal3D still running?)",
                    path.display()
                ))
            }
        }
        let mut parts: Vec<&str> = rel.split('/').collect();
        parts.pop();
        while !parts.is_empty() {
            dirs.insert(parts.join("/"));
            parts.pop();
        }
    }
    let mut dirs: Vec<String> = dirs.into_iter().collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.matches('/').count()));
    for d in dirs {
        let _ = std::fs::remove_dir(folder.join(d)); // only succeeds when empty
    }
    Ok(())
}

/// Non-Windows stand-in for the deferred self-removal (tests): the uninstaller, then the
/// folder if it is empty.
#[cfg(not(windows))]
pub fn remove_installed(folder: &Path, uninstaller: &str) -> Result<(), String> {
    let _ = std::fs::remove_file(folder.join(uninstaller));
    let _ = std::fs::remove_dir(folder);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(root: &Path) -> Vec<String> {
        let mut out = Vec::new();
        fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).unwrap() {
                let p = e.unwrap().path();
                out.push(p.strip_prefix(root).unwrap().display().to_string());
                if p.is_dir() {
                    walk(root, &p, out);
                }
            }
        }
        if root.exists() {
            walk(root, root, &mut out);
        }
        out.sort();
        out
    }

    #[test]
    fn install_then_remove_leaves_only_what_the_user_added() {
        let base = std::env::temp_dir().join(format!("nwsetup-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let folder = base.join("Narwhal3D");
        std::fs::create_dir_all(&base).unwrap();
        let setup = base.join("setup.exe");
        std::fs::write(&setup, b"setup").unwrap();
        let payload: Vec<(String, &[u8])> = vec![
            ("narwhal-host.exe".into(), b"host"),
            ("lib/occt/TKernel.dll".into(), b"k"),
            ("lib/narwhal_geometry_core.dll".into(), b"g"),
        ];
        install(&folder, &payload, &setup).unwrap();
        assert_eq!(
            tree(&folder),
            [
                "lib",
                "lib/narwhal_geometry_core.dll",
                "lib/occt",
                "lib/occt/TKernel.dll",
                "narwhal-host.exe",
                "uninstall.exe"
            ]
        );
        assert_eq!(
            std::fs::read(folder.join("uninstall.exe")).unwrap(),
            b"setup"
        );

        remove(&folder, &payload).unwrap();
        assert_eq!(tree(&folder), ["uninstall.exe"]);
        remove_installed(&folder, crate::UNINSTALLER).unwrap();
        assert!(!folder.exists());

        // A file the user added keeps its folder; nothing else of ours remains.
        install(&folder, &payload, &setup).unwrap();
        std::fs::write(folder.join("lib/mine.txt"), b"x").unwrap();
        remove(&folder, &payload).unwrap();
        remove_installed(&folder, crate::UNINSTALLER).unwrap();
        assert_eq!(tree(&folder), ["lib", "lib/mine.txt"]);
        std::fs::remove_dir_all(&base).unwrap();
    }
}
