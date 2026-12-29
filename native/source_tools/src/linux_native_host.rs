//! The native modeling host in the Linux release (audit A2).
//!
//! The release ships `narwhal-host` where the welcome supervisor looks for it
//! (`native/welcome/src/launch.rs` `native_host`: `runtime/<platform>-<arch>/bin`),
//! together with the geometry core it links and the exact OCCT toolkits, laid out
//! exactly as `native/narwhal_host_bundle` produces them:
//!
//! | ELF | RUNPATH (link time, never rewritten here) |
//! |---|---|
//! | `bin/narwhal-host` | `$ORIGIN/../lib:$ORIGIN/../lib/occt` |
//! | `lib/libnarwhal_geometry_core.so` | `$ORIGIN:$ORIGIN/occt` |
//! | `lib/occt/*` | `$ORIGIN:$ORIGIN/..` |
//!
//! so the host loads without any `LD_LIBRARY_PATH` and without the Blender runtime's
//! OCCT wheel. The input is a checked `narwhal-host-bundle bundle` output directory;
//! only its ELF payload is copied (the bundler's own checker and its reports stay out).
//! Every check reads the dynamic sections directly (`bundle_deps::parse_dynamic`), so
//! no host loader or library directory can satisfy a dependency.
use crate::bundle_deps::parse_dynamic;
use crate::release_common::{is_regular, sha256_file, R};
use serde_json::{json, Value};
use std::{collections::BTreeSet, fs, os::unix::fs::PermissionsExt, path::Path};

/// App-root relative directory the host bundle is merged into.
pub const HOST_ROOT_RELATIVE: &str = "runtime/linux-x86_64";
pub const HOST: &str = "bin/narwhal-host";
pub const GEOMETRY: &str = "lib/libnarwhal_geometry_core.so";
pub const OCCT_DIR: &str = "lib/occt";
pub const HOST_RUNPATH: &str = "$ORIGIN/../lib:$ORIGIN/../lib/occt";
pub const GEOMETRY_RUNPATH: &str = "$ORIGIN:$ORIGIN/occt";
pub const OCCT_RUNPATH: &str = "$ORIGIN:$ORIGIN/..";

/// The release payload paths (app-root relative) the verifier requires.
pub const REQUIRED: [&str; 2] = [
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/narwhal-host",
    "usr/lib/narwhal3d/runtime/linux-x86_64/lib/libnarwhal_geometry_core.so",
];

fn dynamic(path: &Path, rel: &str) -> R<crate::bundle_deps::Dynamic> {
    if !is_regular(path) {
        return Err(format!("native host payload missing or symlinked: {rel}"));
    }
    let bytes = fs::read(path).map_err(|e| format!("{rel}: {e}"))?;
    parse_dynamic(&bytes)?.ok_or_else(|| format!("{rel} is not a dynamic ELF"))
}

fn require_runpath(d: &crate::bundle_deps::Dynamic, rel: &str, want: &str) -> R<()> {
    if !d.rpath.is_empty() {
        return Err(format!(
            "{rel} carries DT_RPATH; only a link-time DT_RUNPATH is accepted"
        ));
    }
    if d.runpath.join(":") != want {
        return Err(format!(
            "{rel} has RUNPATH {:?}, expected {want:?}",
            d.runpath.join(":")
        ));
    }
    Ok(())
}

fn occt_names(root: &Path) -> R<BTreeSet<String>> {
    let dir = root.join(OCCT_DIR);
    if !dir.is_dir() || dir.is_symlink() {
        return Err(format!(
            "native host OCCT directory missing or symlinked: {OCCT_DIR}"
        ));
    }
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        names.insert(name);
    }
    Ok(names)
}

/// Verifies a host bundle rooted at `root` (`bin/`, `lib/`, `lib/occt/`).
pub fn verify(root: &Path) -> R<Value> {
    let host_path = root.join(HOST);
    let host = dynamic(&host_path, HOST)?;
    let mode = fs::metadata(&host_path)
        .map_err(|e| e.to_string())?
        .permissions()
        .mode();
    if mode & 0o111 == 0 {
        return Err(format!("{HOST} is not executable"));
    }
    require_runpath(&host, HOST, HOST_RUNPATH)?;
    if !host
        .needed
        .iter()
        .any(|n| n == "libnarwhal_geometry_core.so")
        || !host.needed.iter().any(|n| n.starts_with("libTK"))
    {
        return Err(format!(
            "{HOST} does not link the exact runtime (geometry core + OCCT); build it with --features exact"
        ));
    }
    let bytes = fs::read(&host_path).map_err(|e| e.to_string())?;
    if !crate::release_common::contains(&bytes, crate::release_common::HOST_BUILD_FEATURES_MARKER) {
        return Err(format!(
            "{HOST} is not an exact + dialogs release build (no build-features marker)"
        ));
    }
    crate::release_common::check_host_geometry_core(&bytes, HOST)?;
    let geometry = dynamic(&root.join(GEOMETRY), GEOMETRY)?;
    require_runpath(&geometry, GEOMETRY, GEOMETRY_RUNPATH)?;
    let occt = occt_names(root)?;
    let mut pending: Vec<(String, String)> = host
        .needed
        .iter()
        .chain(geometry.needed.iter())
        .filter(|n| n.starts_with("libTK"))
        .map(|n| (n.clone(), "host".to_string()))
        .collect();
    let mut seen = BTreeSet::new();
    while let Some((name, by)) = pending.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        if !occt.contains(&name) {
            return Err(format!(
                "OCCT toolkit {name} (needed by {by}) is not packaged in {OCCT_DIR}"
            ));
        }
        let rel = format!("{OCCT_DIR}/{name}");
        let d = dynamic(&root.join(&rel), &rel)?;
        require_runpath(&d, &rel, OCCT_RUNPATH)?;
        pending.extend(
            d.needed
                .iter()
                .filter(|n| n.starts_with("libTK"))
                .map(|n| (n.clone(), name.clone())),
        );
    }
    for name in &occt {
        let rel = format!("{OCCT_DIR}/{name}");
        let d = dynamic(&root.join(&rel), &rel)?;
        require_runpath(&d, &rel, OCCT_RUNPATH)?;
    }
    Ok(json!({
        "host_sha256": sha256_file(&host_path)?,
        "geometry_core_sha256": sha256_file(&root.join(GEOMETRY))?,
        "occt_libraries": occt.len(),
        "runpath": HOST_RUNPATH,
    }))
}

/// Copies the ELF payload of a checked host bundle into `app_root/runtime/linux-x86_64`
/// and verifies the staged copy. Refuses an unverifiable input before writing anything.
pub fn stage(bundle: &Path, app_root: &Path) -> R<Value> {
    let input = verify(bundle).map_err(|e| format!("native host bundle input: {e}"))?;
    let target = app_root.join(HOST_ROOT_RELATIVE);
    let mut files = vec![HOST.to_string(), GEOMETRY.to_string()];
    files.extend(
        occt_names(bundle)?
            .into_iter()
            .map(|n| format!("{OCCT_DIR}/{n}")),
    );
    for rel in &files {
        let to = target.join(rel);
        if to.exists() {
            return Err(format!("native host payload would overwrite {rel}"));
        }
        fs::create_dir_all(to.parent().unwrap()).map_err(|e| e.to_string())?;
        fs::copy(bundle.join(rel), &to).map_err(|e| format!("{rel}: {e}"))?;
        let mode = if rel == HOST { 0o755 } else { 0o644 };
        fs::set_permissions(&to, fs::Permissions::from_mode(mode)).map_err(|e| e.to_string())?;
    }
    let staged = verify(&target).map_err(|e| format!("staged native host: {e}"))?;
    if staged != input {
        return Err("staged native host differs from its verified input".into());
    }
    Ok(staged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle_deps::tests::fake_elf;
    use std::path::PathBuf;

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn put(root: &Path, rel: &str, bytes: Vec<u8>, mode: u32) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, bytes).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(mode)).unwrap();
    }
    /// A host ELF carrying the release build-features marker.
    fn host_elf(needed: &[&str], runpath: Option<&str>, rpath: Option<&str>) -> Vec<u8> {
        let mut bytes = fake_elf(needed, runpath, rpath);
        bytes.extend_from_slice(crate::release_common::HOST_BUILD_FEATURES_MARKER);
        bytes.extend_from_slice(crate::release_common::HOSTDOC_GEOMETRY_CORE_MARKER);
        bytes
    }
    fn bundle(tag: &str) -> Dir {
        let d =
            Dir(std::env::temp_dir().join(format!("nw-native-host-{tag}-{}", std::process::id())));
        let _ = fs::remove_dir_all(&d.0);
        let r = &d.0;
        put(
            r,
            HOST,
            host_elf(
                &["libnarwhal_geometry_core.so", "libTKernel.so", "libc.so.6"],
                Some(HOST_RUNPATH),
                None,
            ),
            0o755,
        );
        put(
            r,
            GEOMETRY,
            fake_elf(&["libTKBRep.so"], Some(GEOMETRY_RUNPATH), None),
            0o644,
        );
        put(
            r,
            "lib/occt/libTKernel.so",
            fake_elf(&["libc.so.6"], Some(OCCT_RUNPATH), None),
            0o644,
        );
        put(
            r,
            "lib/occt/libTKBRep.so",
            fake_elf(&["libTKernel.so"], Some(OCCT_RUNPATH), None),
            0o644,
        );
        // Bundler-only files that must not reach the release.
        put(
            r,
            "bin/narwhal-host-bundle",
            fake_elf(&[], Some(HOST_RUNPATH), None),
            0o755,
        );
        put(r, "SHA256SUMS.tsv", b"x".to_vec(), 0o644);
        d
    }

    #[test]
    fn a_checked_bundle_verifies_and_stages_only_its_payload() {
        let b = bundle("ok");
        let record = verify(&b.0).unwrap();
        assert_eq!(record["occt_libraries"], json!(2));
        let app = Dir(b.0.with_extension("app"));
        let _ = fs::remove_dir_all(&app.0);
        assert_eq!(stage(&b.0, &app.0).unwrap(), record);
        let t = app.0.join(HOST_ROOT_RELATIVE);
        assert!(t.join(HOST).is_file() && t.join("lib/occt/libTKBRep.so").is_file());
        assert!(!t.join("bin/narwhal-host-bundle").exists() && !t.join("SHA256SUMS.tsv").exists());
        assert!(stage(&b.0, &app.0).unwrap_err().contains("overwrite"));
        for p in REQUIRED {
            assert!(app
                .0
                .join(p.trim_start_matches("usr/lib/narwhal3d/"))
                .is_file());
        }
    }

    #[test]
    fn every_defect_is_refused_by_name() {
        type Damage<'a> = &'a dyn Fn(&Path);
        let cases: [(&str, Damage, &str); 8] = [
            (
                "partialfeatures",
                &|r| {
                    let mut bytes = fake_elf(
                        &["libnarwhal_geometry_core.so", "libTKernel.so"],
                        Some(HOST_RUNPATH),
                        None,
                    );
                    bytes.extend_from_slice(b"NARWHAL_HOST_BUILD_FEATURES_V1=exact;");
                    put(r, HOST, bytes, 0o755)
                },
                "exact + dialogs",
            ),
            (
                "rpath",
                &|r| {
                    put(
                        r,
                        HOST,
                        fake_elf(
                            &["libnarwhal_geometry_core.so", "libTKernel.so"],
                            None,
                            Some(HOST_RUNPATH),
                        ),
                        0o755,
                    )
                },
                "DT_RPATH",
            ),
            (
                "hostrun",
                &|r| {
                    put(
                        r,
                        HOST,
                        fake_elf(
                            &["libnarwhal_geometry_core.so", "libTKernel.so"],
                            Some("/opt/occt"),
                            None,
                        ),
                        0o755,
                    )
                },
                "expected",
            ),
            (
                "notexact",
                &|r| {
                    put(
                        r,
                        HOST,
                        fake_elf(&["libc.so.6"], Some(HOST_RUNPATH), None),
                        0o755,
                    )
                },
                "exact runtime",
            ),
            (
                "noexec",
                &|r| fs::set_permissions(r.join(HOST), fs::Permissions::from_mode(0o644)).unwrap(),
                "not executable",
            ),
            (
                "georun",
                &|r| {
                    put(
                        r,
                        GEOMETRY,
                        fake_elf(&["libTKBRep.so"], Some("$ORIGIN"), None),
                        0o644,
                    )
                },
                GEOMETRY,
            ),
            (
                "missingtk",
                &|r| fs::remove_file(r.join("lib/occt/libTKernel.so")).unwrap(),
                "libTKernel.so",
            ),
            (
                "occtrun",
                &|r| {
                    put(
                        r,
                        "lib/occt/libTKBRep.so",
                        fake_elf(&["libTKernel.so"], None, None),
                        0o644,
                    )
                },
                "libTKBRep.so has RUNPATH",
            ),
        ];
        for (tag, damage, expect) in cases {
            let b = bundle(tag);
            damage(&b.0);
            let e = verify(&b.0).unwrap_err();
            assert!(e.contains(expect), "{tag}: {e}");
            let app = b.0.with_extension("app");
            assert!(stage(&b.0, &app).is_err() && !app.exists(), "{tag} staged");
        }
    }
}
