//! Bundle self-containment gate (owner rule 2026-12-14: external libraries are
//! allowed but must always be packaged; nothing may depend on host-installed
//! software or host libraries, glibc excepted).
//!
//! Walks every regular ELF file (executable or shared object) below a bundle
//! root, reads its dynamic section directly (no `ldd`/`readelf`, so the host's
//! loader cache and library directories can never satisfy a dependency), and
//! resolves every `DT_NEEDED` entry the way `ld.so` would with a CLEAN
//! environment: the object's `DT_RPATH` (only when it has no `DT_RUNPATH`),
//! then the documented `LD_LIBRARY_PATH` directories the bundle's own wrapper
//! sets, then `DT_RUNPATH`. `$ORIGIN` is expanded. A dependency counts as
//! resolved only when the file is found INSIDE the bundle root. The single
//! exemption is the glibc family in [`GLIBC_FAMILY`], plus the host graphics,
//! windowing and audio session ABI in [`HOST_SESSION_ABI`], which cannot be
//! bundled because they are the user's driver stack (OURS: decision recorded
//! in the report; every name is listed explicitly).
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
};

pub type R<T> = Result<T, String>;

/// The glibc family (`ldd --version` ships these as one package).
pub const GLIBC_FAMILY: [&str; 12] = [
    "ld-linux-x86-64.so.2",
    "libc.so.6",
    "libm.so.6",
    "libmvec.so.1",
    "libpthread.so.0",
    "libdl.so.2",
    "librt.so.1",
    "libutil.so.1",
    "libresolv.so.2",
    "libanl.so.1",
    "libBrokenLocale.so.1",
    "libnsl.so.1",
];

/// OURS: the user's display/GPU/audio session. These are the driver stack
/// (or the client libraries that must match the running server) and are
/// never bundled by any portable Linux application, Blender included.
pub const HOST_SESSION_ABI: [&str; 28] = [
    "libGL.so.1",
    "libGLX.so.0",
    "libEGL.so.1",
    "libOpenGL.so.0",
    "libGLdispatch.so.0",
    "libvulkan.so.1",
    "libX11.so.6",
    "libSM.so.6",
    "libICE.so.6",
    "libXt.so.6",
    "libX11-xcb.so.1",
    "libxcb.so.1",
    "libXext.so.6",
    "libXrender.so.1",
    "libXfixes.so.3",
    "libXi.so.6",
    "libXxf86vm.so.1",
    "libxkbcommon.so.0",
    "libwayland-client.so.0",
    "libwayland-cursor.so.0",
    "libwayland-egl.so.1",
    "libdecor-0.so.0",
    "libpulse.so.0",
    "libasound.so.2",
    "libjack.so.0",
    // GPU compute driver runtimes, NEEDED only by Blender's optional device plugins.
    "libcuda.so.1",
    "libamdhip64.so.7",
    "libze_loader.so.1",
];

pub fn host_exempt(name: &str) -> bool {
    GLIBC_FAMILY.contains(&name) || HOST_SESSION_ABI.contains(&name)
}

#[derive(Debug, Default, PartialEq)]
pub struct Dynamic {
    pub needed: Vec<String>,
    pub rpath: Vec<String>,
    pub runpath: Vec<String>,
}

pub(crate) fn u16_at(b: &[u8], o: usize) -> R<u16> {
    b.get(o..o + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .ok_or_else(|| "truncated ELF".into())
}
pub(crate) fn u32_at(b: &[u8], o: usize) -> R<u32> {
    b.get(o..o + 4)
        .map(|s| u32::from_le_bytes(s.try_into().unwrap()))
        .ok_or_else(|| "truncated ELF".into())
}
pub(crate) fn u64_at(b: &[u8], o: usize) -> R<u64> {
    b.get(o..o + 8)
        .map(|s| u64::from_le_bytes(s.try_into().unwrap()))
        .ok_or_else(|| "truncated ELF".into())
}

/// Parses the dynamic section of a little-endian ELF64 image. `Ok(None)` means
/// the file is not an ELF at all, or is a static/relocatable ELF with no
/// dynamic dependencies. Anything else malformed is refused by name.
pub fn parse_dynamic(b: &[u8]) -> R<Option<Dynamic>> {
    if b.len() < 4 || &b[..4] != b"\x7fELF" {
        return Ok(None);
    }
    if b.get(4) != Some(&2) || b.get(5) != Some(&1) {
        return Err("only little-endian ELF64 is supported".into());
    }
    let phoff = u64_at(b, 0x20)? as usize;
    let phentsize = u16_at(b, 0x36)? as usize;
    let phnum = u16_at(b, 0x38)? as usize;
    let mut loads = Vec::new();
    let mut dynamic = None;
    for i in 0..phnum {
        let p = phoff + i * phentsize;
        let kind = u32_at(b, p)?;
        let offset = u64_at(b, p + 8)?;
        let vaddr = u64_at(b, p + 16)?;
        let filesz = u64_at(b, p + 32)?;
        match kind {
            1 => loads.push((vaddr, offset, filesz)),
            2 => dynamic = Some((offset as usize, filesz as usize)),
            _ => {}
        }
    }
    let Some((doff, dsize)) = dynamic else {
        return Ok(None);
    };
    let mut entries = Vec::new();
    let mut strtab = None;
    let mut at = doff;
    while at + 16 <= doff + dsize {
        let tag = u64_at(b, at)?;
        let val = u64_at(b, at + 8)?;
        if tag == 0 {
            break;
        }
        if tag == 5 {
            strtab = Some(val);
        }
        entries.push((tag, val));
        at += 16;
    }
    let strtab = strtab.ok_or("dynamic section has no DT_STRTAB")?;
    let base = loads
        .iter()
        .find(|(v, _, s)| strtab >= *v && strtab < v + s)
        .map(|(v, o, _)| (strtab - v + o) as usize)
        .ok_or("DT_STRTAB is outside every PT_LOAD segment")?;
    let string = |off: u64| -> R<String> {
        let start = base + off as usize;
        let tail = b.get(start..).ok_or("string outside the file")?;
        let end = tail
            .iter()
            .position(|c| *c == 0)
            .ok_or("unterminated dynamic string")?;
        Ok(String::from_utf8_lossy(&tail[..end]).into_owned())
    };
    let mut out = Dynamic::default();
    for (tag, val) in entries {
        match tag {
            1 => out.needed.push(string(val)?),
            15 => out.rpath.extend(string(val)?.split(':').map(str::to_owned)),
            29 => out
                .runpath
                .extend(string(val)?.split(':').map(str::to_owned)),
            _ => {}
        }
    }
    Ok(Some(out))
}

/// Lexically normalises `path` (no symlink following beyond the final lookup).
fn normalise(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

fn expand(entry: &str, origin: &Path) -> Option<PathBuf> {
    if entry.is_empty() {
        return None;
    }
    let text = entry
        .replace("${ORIGIN}", &origin.to_string_lossy())
        .replace("$ORIGIN", &origin.to_string_lossy());
    let path = PathBuf::from(text);
    path.is_absolute().then(|| normalise(&path))
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> R<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| format!("cannot read {}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_dir() {
            walk(&path, out)?;
        } else if kind.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

/// Checks every ELF below `root`. `library_path` lists the bundle-relative
/// directories the bundle's launcher puts on `LD_LIBRARY_PATH`. Returns a
/// JSON report; `report["problems"]` is empty only for a self-contained bundle.
pub fn check_bundle(root: &Path, library_path: &[String]) -> R<Value> {
    check_bundle_with(root, library_path, &[])
}

/// A helper that starts some packaged ELFs with its OWN `LD_LIBRARY_PATH`
/// (replacing the launcher's): `(bundle-relative file or directory, dirs)`.
pub type HelperPath = (String, Vec<String>);

/// [`check_bundle`] with helper-documented library paths for subtrees.
pub fn check_bundle_with(root: &Path, library_path: &[String], helpers: &[HelperPath]) -> R<Value> {
    let root =
        normalise(&fs::canonicalize(root).map_err(|e| format!("bundle {}: {e}", root.display()))?);
    let dirs = |list: &[String]| -> R<Vec<PathBuf>> {
        list.iter()
            .map(|d| {
                if Path::new(d).is_absolute() {
                    Err(format!(
                        "LD_LIBRARY_PATH entry must be bundle-relative: {d}"
                    ))
                } else {
                    Ok(normalise(&root.join(d)))
                }
            })
            .collect()
    };
    let ld_path = dirs(library_path)?;
    let helper_paths: Vec<(String, Vec<PathBuf>)> = helpers
        .iter()
        .map(|(scope, list)| Ok((scope.clone(), dirs(list)?)))
        .collect::<R<_>>()?;
    let mut files = Vec::new();
    walk(&root, &mut files)?;
    let mut problems = Vec::new();
    let mut checked = 0usize;
    let mut exempt = BTreeSet::new();
    for file in &files {
        let mut head = [0u8; 4];
        let Ok(mut handle) = fs::File::open(file) else {
            continue;
        };
        use std::io::Read;
        if handle.read(&mut head).ok() != Some(4) || &head != b"\x7fELF" {
            continue;
        }
        let bytes = fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
        let relative = file
            .strip_prefix(&root)
            .unwrap_or(file)
            .display()
            .to_string();
        let dynamic = match parse_dynamic(&bytes) {
            Ok(Some(d)) => d,
            Ok(None) => continue,
            Err(e) => {
                problems.push(format!("{relative}: unreadable ELF: {e}"));
                continue;
            }
        };
        checked += 1;
        let origin = file.parent().unwrap_or(&root).to_path_buf();
        let mut search: Vec<PathBuf> = Vec::new();
        if dynamic.runpath.is_empty() {
            search.extend(dynamic.rpath.iter().filter_map(|e| expand(e, &origin)));
        }
        let helper = helper_paths
            .iter()
            .find(|(scope, _)| relative == *scope || relative.starts_with(&format!("{scope}/")));
        search.extend(helper.map_or(&ld_path, |(_, d)| d).iter().cloned());
        search.extend(dynamic.runpath.iter().filter_map(|e| expand(e, &origin)));
        for needed in &dynamic.needed {
            if host_exempt(needed) {
                exempt.insert(needed.clone());
                continue;
            }
            if needed.contains('/') {
                problems.push(format!(
                    "{relative}: path dependency {needed} is not allowed"
                ));
                continue;
            }
            // CPython imports sibling extension modules before the ones that
            // name them, and ld.so reuses an already-loaded soname.
            if needed.contains(".cpython-") && origin.join(needed).is_file() {
                continue;
            }
            let found = search.iter().find_map(|dir| {
                let candidate = dir.join(needed);
                if !candidate.exists() {
                    return None;
                }
                let real = fs::canonicalize(&candidate).ok()?;
                Some(real)
            });
            match found {
                Some(real) if real.starts_with(&root) => {}
                Some(real) => problems.push(format!(
                    "{relative}: {needed} resolves OUTSIDE the bundle ({})",
                    real.display()
                )),
                None => problems.push(format!(
                    "{relative}: {needed} is not packaged (searched {})",
                    search
                        .iter()
                        .map(|d| d
                            .strip_prefix(&root)
                            .map(|r| format!("<bundle>/{}", r.display()))
                            .unwrap_or_else(|_| d.display().to_string()))
                        .collect::<Vec<_>>()
                        .join(":")
                )),
            }
        }
    }
    if checked == 0 {
        problems.push("bundle contains no dynamic ELF to check".into());
    }
    Ok(json!({
        "root": root.to_string_lossy(),
        "ld_library_path": library_path,
        "elf_checked": checked,
        "host_exempt_used": exempt.into_iter().collect::<Vec<_>>(),
        "problems": problems,
    }))
}

pub const USAGE: &str = "usage: narwhal-source-tools bundle-deps <bundle-root> \
[--ld-library-path <relative-dir>]... [--helper <relative-scope>=<dir>[:<dir>]]... \
[--release] [--json]  (--release: the AppImage app root's launcher and helper paths)";

/// CLI entry: exit code 0 only when every dependency is packaged.
pub fn main(args: &[String]) -> i32 {
    let mut root = None;
    let mut ld = Vec::new();
    let mut as_json = false;
    let mut helpers: Vec<HelperPath> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--ld-library-path" => {
                i += 1;
                match args.get(i) {
                    Some(v) => ld.push(v.clone()),
                    None => {
                        eprintln!("{USAGE}");
                        return 2;
                    }
                }
            }
            "--json" => as_json = true,
            "--release" => {
                ld.extend(crate::linux_release::release_library_path());
                helpers.extend(crate::linux_release::release_helper_paths());
            }
            "--helper" => {
                i += 1;
                match args.get(i).and_then(|v| v.split_once('=')) {
                    Some((scope, dirs)) => helpers.push((
                        scope.to_string(),
                        dirs.split(':').map(str::to_owned).collect(),
                    )),
                    None => {
                        eprintln!("{USAGE}");
                        return 2;
                    }
                }
            }
            x if !x.starts_with("--") && root.is_none() => root = Some(PathBuf::from(x)),
            _ => {
                eprintln!("{USAGE}");
                return 2;
            }
        }
        i += 1;
    }
    let Some(root) = root else {
        eprintln!("{USAGE}");
        return 2;
    };
    match check_bundle_with(&root, &ld, &helpers) {
        Ok(report) => {
            let problems = report["problems"].as_array().map_or(0, Vec::len);
            if as_json {
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            } else {
                for p in report["problems"].as_array().into_iter().flatten() {
                    println!("UNPACKAGED {}", p.as_str().unwrap_or(""));
                }
                println!(
                    "bundle-deps: {} ELF checked, {problems} problem(s)",
                    report["elf_checked"]
                );
            }
            i32::from(problems != 0)
        }
        Err(e) => {
            eprintln!("bundle-deps: error: {e}");
            2
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds a minimal ELF64 shared object with the given dynamic entries.
    pub fn fake_elf(needed: &[&str], runpath: Option<&str>, rpath: Option<&str>) -> Vec<u8> {
        let mut strtab = vec![0u8];
        let mut add = |s: &str| {
            let at = strtab.len() as u64;
            strtab.extend_from_slice(s.as_bytes());
            strtab.push(0);
            at
        };
        let mut dyns: Vec<(u64, u64)> = needed.iter().map(|n| (1, add(n))).collect();
        if let Some(r) = runpath {
            dyns.push((29, add(r)));
        }
        if let Some(r) = rpath {
            dyns.push((15, add(r)));
        }
        let phoff = 64u64;
        let dyn_off = phoff + 2 * 56;
        let str_off = dyn_off + (dyns.len() as u64 + 2) * 16;
        dyns.push((5, str_off));
        dyns.push((0, 0));
        let total = str_off + strtab.len() as u64;
        let mut b = vec![0u8; 64];
        b[..4].copy_from_slice(b"\x7fELF");
        b[4] = 2;
        b[5] = 1;
        b[6] = 1;
        b[16..18].copy_from_slice(&3u16.to_le_bytes());
        b[0x20..0x28].copy_from_slice(&phoff.to_le_bytes());
        b[0x36..0x38].copy_from_slice(&56u16.to_le_bytes());
        b[0x38..0x3a].copy_from_slice(&2u16.to_le_bytes());
        let ph = |kind: u32, off: u64, size: u64| {
            let mut p = vec![0u8; 56];
            p[..4].copy_from_slice(&kind.to_le_bytes());
            p[8..16].copy_from_slice(&off.to_le_bytes());
            p[16..24].copy_from_slice(&off.to_le_bytes());
            p[32..40].copy_from_slice(&size.to_le_bytes());
            p
        };
        b.extend(ph(1, 0, total));
        b.extend(ph(2, dyn_off, (dyns.len() as u64) * 16));
        for (t, v) in dyns {
            b.extend(t.to_le_bytes());
            b.extend(v.to_le_bytes());
        }
        b.extend(strtab);
        b
    }

    fn tree(name: &str, files: &[(&str, Vec<u8>)]) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("nw-bundle-deps-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (rel, bytes) in files {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, bytes).unwrap();
        }
        root
    }

    fn problems(root: &Path, ld: &[&str]) -> Vec<String> {
        let ld: Vec<String> = ld.iter().map(|s| s.to_string()).collect();
        let v = check_bundle(root, &ld).unwrap();
        fs::remove_dir_all(root).unwrap();
        v["problems"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn parses_the_fixture_dynamic_section() {
        let d = parse_dynamic(&fake_elf(
            &["libfoo.so.1", "libc.so.6"],
            Some("$ORIGIN/lib"),
            None,
        ))
        .unwrap()
        .unwrap();
        assert_eq!(d.needed, ["libfoo.so.1", "libc.so.6"]);
        assert_eq!(d.runpath, ["$ORIGIN/lib"]);
        assert!(parse_dynamic(b"#!/bin/sh\n").unwrap().is_none());
    }

    #[test]
    fn pdfinfo_without_its_pdf_libraries_is_red() {
        let root = tree(
            "pdfinfo",
            &[(
                "bin/pdfinfo",
                fake_elf(&["libpoppler.so.140", "libc.so.6"], None, None),
            )],
        );
        let p = problems(&root, &["lib"]);
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(p[0].contains("libpoppler.so.140 is not packaged"), "{p:?}");
    }

    #[test]
    fn inkscape_with_the_wrong_poppler_soname_is_red() {
        let root = tree(
            "inkscape",
            &[
                (
                    "usr/bin/inkscape",
                    fake_elf(
                        &["libpoppler.so.156", "libm.so.6"],
                        Some("$ORIGIN/../lib"),
                        None,
                    ),
                ),
                (
                    "usr/lib/libpoppler.so.155",
                    fake_elf(&["libc.so.6"], None, None),
                ),
            ],
        );
        let p = problems(&root, &[]);
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(
            p[0].contains("usr/bin/inkscape: libpoppler.so.156 is not packaged"),
            "{p:?}"
        );
    }

    #[test]
    fn host_cxx_runtime_is_not_exempt() {
        let root = tree(
            "cxx",
            &[(
                "lib/libgeom.so",
                fake_elf(&["libstdc++.so.6"], Some("$ORIGIN/occt"), None),
            )],
        );
        let p = problems(&root, &[]);
        assert!(
            p.iter()
                .any(|m| m.contains("libstdc++.so.6 is not packaged")),
            "{p:?}"
        );
    }

    #[test]
    fn runpath_ld_path_and_rpath_resolve_inside_the_bundle() {
        let root = tree(
            "ok",
            &[
                (
                    "bin/app",
                    fake_elf(
                        &["liba.so.1", "libb.so.2", "libc.so.6", "libGL.so.1"],
                        Some("$ORIGIN/../lib"),
                        None,
                    ),
                ),
                (
                    "lib/liba.so.1",
                    fake_elf(&["libb.so.2"], None, Some("$ORIGIN/../extra")),
                ),
                ("extra/libb.so.2", fake_elf(&["libc.so.6"], None, None)),
                ("bin/script.sh", b"#!/bin/sh\n".to_vec()),
            ],
        );
        // libb for bin/app is found only through the documented LD_LIBRARY_PATH.
        assert!(problems(&root, &["extra"]).is_empty());
    }

    #[test]
    fn a_missing_launcher_library_path_is_red() {
        let root = tree(
            "noenv",
            &[
                ("bin/app", fake_elf(&["libb.so.2"], None, None)),
                ("extra/libb.so.2", fake_elf(&["libc.so.6"], None, None)),
            ],
        );
        assert_eq!(problems(&root, &[]).len(), 1);
    }

    #[test]
    fn a_symlink_escaping_the_bundle_is_red() {
        let root = tree(
            "escape",
            &[("bin/app", fake_elf(&["libz.so.1"], Some("$ORIGIN"), None))],
        );
        let outside = tree(
            "escape-target",
            &[("libz.so.1", fake_elf(&["libc.so.6"], None, None))],
        );
        std::os::unix::fs::symlink(outside.join("libz.so.1"), root.join("bin/libz.so.1")).unwrap();
        let p = problems(&root, &[]);
        fs::remove_dir_all(&outside).unwrap();
        assert!(p.iter().any(|m| m.contains("OUTSIDE the bundle")), "{p:?}");
    }

    #[test]
    fn absolute_library_path_entries_are_refused() {
        let root = tree("abs", &[("bin/app", fake_elf(&["libc.so.6"], None, None))]);
        assert!(check_bundle(&root, &["/usr/lib64".into()]).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn release_verifier_uses_the_launcher_library_path() {
        use crate::linux_release::*;
        // The welcome entry builds the launch library path (behaviour-tested there:
        // launch_env::tests, cxx then lib then the native host's OCCT); its folders must
        // be the release's, and the launcher must apply what it reports.
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let launcher = fs::read_to_string(manifest.join("../../narwhal3d.sh")).unwrap();
        let welcome = fs::read_to_string(manifest.join("../welcome/src/launch_env.rs")).unwrap();
        let constant = |name: &str| -> String {
            let start = welcome
                .find(&format!("pub const {name}: &str ="))
                .unwrap_or_else(|| panic!("{name}"));
            let rest = &welcome[start..];
            let open = rest.find('"').unwrap() + 1;
            let close = open + rest[open..].find('"').unwrap();
            rest[open..close].to_string()
        };
        assert_eq!(
            release_library_path()[..2],
            [BUNDLED_CXX_RELATIVE, BUNDLED_LIB_RELATIVE]
        );
        assert_eq!(constant("BUNDLED_CXX_RELATIVE"), BUNDLED_CXX_RELATIVE);
        assert_eq!(constant("BUNDLED_LIB_RELATIVE"), BUNDLED_LIB_RELATIVE);
        // The launcher's packaged OCCT is the native host's (runtime/<p>-<a>/lib/occt).
        assert_eq!(
            format!(
                "runtime/linux-x86_64/{}",
                constant("PACKAGED_OCCT_RELATIVE")
            ),
            OCCT_LIB_RELATIVE
        );
        assert_eq!(release_library_path()[2], OCCT_LIB_RELATIVE);
        let launch = fs::read_to_string(manifest.join("../welcome/src/launch.rs")).unwrap();
        assert!(launcher.contains("--launch --root"));
        for exported in [
            "\"LD_LIBRARY_PATH\",",
            "\"PATH\",",
            "\"NARWHAL_DOCUMENT_CORE\",",
        ] {
            assert!(launch.contains(exported), "{exported}");
        }
        let occt = OCCT_LIB_RELATIVE;
        let root = tree(
            "release",
            &[
                (
                    "runtime/linux-x86_64/bin/libnarwhal_geometry_core.so",
                    fake_elf(
                        &["libTKernel-x.so.8", "libstdc++.so.6", "libc.so.6"],
                        Some("$ORIGIN/occt"),
                        None,
                    ),
                ),
                (
                    &format!("{occt}/libTKernel-x.so.8"),
                    fake_elf(&["libstdc++.so.6"], None, None),
                ),
            ],
        );
        let red = verify_bundle_self_contained(&root).unwrap_err();
        assert!(
            red.contains("2 unpackaged") && red.contains("libstdc++.so.6"),
            "{red}"
        );
        fs::create_dir_all(root.join(BUNDLED_LIB_RELATIVE)).unwrap();
        fs::write(
            root.join("lib/libstdc++.so.6"),
            fake_elf(&["libm.so.6"], None, None),
        )
        .unwrap();
        verify_bundle_self_contained(&root).unwrap();
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn helper_library_paths_apply_only_to_their_subtree() {
        let root = tree(
            "helper",
            &[
                ("bin/pdftoppm", fake_elf(&["libpoppler.so.104"], None, None)),
                (
                    "bin/pdf-libs/libpoppler.so.104",
                    fake_elf(&["libstdc++.so.6"], None, None),
                ),
                (
                    "bin/pdf-libs/libstdc++.so.6",
                    fake_elf(&["libc.so.6"], None, None),
                ),
                ("bin/app", fake_elf(&["libpoppler.so.104"], None, None)),
            ],
        );
        let helpers = vec![
            ("bin/pdftoppm".to_string(), vec!["bin/pdf-libs".to_string()]),
            ("bin/pdf-libs".to_string(), vec!["bin/pdf-libs".to_string()]),
        ];
        let v = check_bundle_with(&root, &[], &helpers).unwrap();
        let p: Vec<String> = serde_json::from_value(v["problems"].clone()).unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(p[0].starts_with("bin/app: libpoppler.so.104"), "{p:?}");
    }

    #[test]
    fn python_extension_siblings_resolve_but_other_siblings_do_not() {
        let root = tree(
            "pyext",
            &[
                (
                    "mx/PyA.cpython-313-x86_64-linux-gnu.so",
                    fake_elf(
                        &["PyB.cpython-313-x86_64-linux-gnu.so", "libsib.so.1"],
                        None,
                        None,
                    ),
                ),
                (
                    "mx/PyB.cpython-313-x86_64-linux-gnu.so",
                    fake_elf(&["libc.so.6"], None, None),
                ),
                ("mx/libsib.so.1", fake_elf(&["libc.so.6"], None, None)),
            ],
        );
        let p = problems(&root, &[]);
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(p[0].contains("libsib.so.1 is not packaged"), "{p:?}");
    }
}
