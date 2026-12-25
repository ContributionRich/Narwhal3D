// SPDX-License-Identifier: GPL-3.0-or-later
//! Placing and removing the payload's files under the install folder.
use std::path::Path;

/// The list of files the installed version put in the folder, one relative path per line.
/// An upgrade reads it to remove what the old version had and the new one lacks, and the
/// uninstaller reads it so a file from any earlier version is still removed.
pub const MANIFEST: &str = "installed-files.txt";

fn manifest_entries(folder: &Path) -> Vec<String> {
    std::fs::read_to_string(folder.join(MANIFEST))
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.is_empty() && crate::archive::safe_relative(l) && *l != MANIFEST)
        .map(str::to_owned)
        .collect()
}

/// Writes every payload file under `folder` and a copy of `setup` as the uninstaller
/// (it carries the same payload, so it knows exactly which files are ours). Installing
/// over an earlier version first removes the files that version listed and this payload
/// does not have (an upgrade leaves nothing stale), then records this payload's list.
pub fn install(folder: &Path, payload: &[(String, &[u8])], setup: &Path) -> Result<(), String> {
    let new: std::collections::BTreeSet<&str> = payload.iter().map(|(r, _)| r.as_str()).collect();
    let stale: Vec<String> = manifest_entries(folder)
        .into_iter()
        .filter(|r| !new.contains(r.as_str()))
        .collect();
    remove_paths(folder, stale.iter().map(String::as_str))?;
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
    let mut list: String = new.iter().map(|r| format!("{r}\n")).collect();
    if list.is_empty() {
        list.push('\n');
    }
    std::fs::write(folder.join(MANIFEST), list).map_err(|e| format!("{MANIFEST}: {e}"))?;
    Ok(())
}

/// Removes the payload's files (already-missing ones are fine) and then every folder they
/// left empty, deepest first. The install folder itself is left to the caller, which still
/// has the uninstaller running inside it.
pub fn remove(folder: &Path, payload: &[(String, &[u8])]) -> Result<(), String> {
    let mut all: std::collections::BTreeSet<String> =
        manifest_entries(folder).into_iter().collect();
    all.extend(payload.iter().map(|(r, _)| r.clone()));
    all.insert(MANIFEST.to_owned());
    remove_paths(folder, all.iter().map(String::as_str))
}

fn remove_paths<'a>(folder: &Path, rels: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let mut dirs = std::collections::BTreeSet::new();
    for rel in rels {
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
                "installed-files.txt",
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

    /// Installing a newer version over an older one removes the files only the old one
    /// had (and folders they leave empty); uninstalling then leaves nothing, even a file
    /// the running uninstaller's own payload never listed.
    #[test]
    fn upgrade_removes_files_the_new_version_lacks() {
        let base = std::env::temp_dir().join(format!("nwsetup-upgrade-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let folder = base.join("Narwhal3D");
        std::fs::create_dir_all(&base).unwrap();
        let setup = base.join("setup.exe");
        std::fs::write(&setup, b"setup").unwrap();
        let old: Vec<(String, &[u8])> = vec![
            ("narwhal-host.exe".into(), b"host1"),
            ("lib/old/gone.dll".into(), b"o"),
            ("lib/kept.dll".into(), b"k1"),
        ];
        let new: Vec<(String, &[u8])> = vec![
            ("narwhal-host.exe".into(), b"host2"),
            ("lib/kept.dll".into(), b"k2"),
            ("lib/added.dll".into(), b"a"),
        ];
        install(&folder, &old, &setup).unwrap();
        install(&folder, &new, &setup).unwrap();
        assert_eq!(
            tree(&folder),
            [
                "installed-files.txt",
                "lib",
                "lib/added.dll",
                "lib/kept.dll",
                "narwhal-host.exe",
                "uninstall.exe"
            ]
        );
        assert_eq!(std::fs::read(folder.join("lib/kept.dll")).unwrap(), b"k2");
        // An uninstaller whose payload lacks a listed file still removes it.
        std::fs::write(folder.join("lib/old.dll"), b"x").unwrap();
        std::fs::write(folder.join(MANIFEST), "lib/old.dll\n../escape.txt\n").unwrap();
        std::fs::write(base.join("escape.txt"), b"keep").unwrap();
        remove(&folder, &new).unwrap();
        remove_installed(&folder, crate::UNINSTALLER).unwrap();
        assert!(!folder.exists());
        assert!(
            base.join("escape.txt").exists(),
            "unsafe manifest path refused"
        );
        std::fs::remove_dir_all(&base).unwrap();
    }
}

/// The folders above `file` that do not exist yet, outermost first: what install creates
/// for the shortcut and therefore the only folders uninstall may take away again (an
/// initialised Windows profile has them all; a bare one may not).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn missing_folders(file: &Path, exists: impl Fn(&Path) -> bool) -> Vec<std::path::PathBuf> {
    let mut out: Vec<_> = file
        .ancestors()
        .skip(1)
        .take_while(|d| !d.as_os_str().is_empty() && !exists(d))
        .map(Path::to_path_buf)
        .collect();
    out.reverse();
    out
}

#[cfg(test)]
mod folder_tests {
    use super::*;

    #[test]
    fn only_the_missing_folders_above_the_shortcut_are_listed_outermost_first() {
        let lnk = Path::new("/r/Microsoft/Windows/Start Menu/Programs/Narwhal3D.lnk");
        let have = |d: &Path| d == Path::new("/r/Microsoft") || d == Path::new("/r");
        assert_eq!(
            missing_folders(lnk, have),
            vec![
                Path::new("/r/Microsoft/Windows").to_path_buf(),
                Path::new("/r/Microsoft/Windows/Start Menu").to_path_buf(),
                Path::new("/r/Microsoft/Windows/Start Menu/Programs").to_path_buf(),
            ]
        );
        assert!(missing_folders(lnk, |_| true).is_empty());
    }
}
