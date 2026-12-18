// SPDX-License-Identifier: GPL-3.0-or-later
//! Dependency-free Linux development bundle builder/checker. External utilities
//! (readelf, ldd, sha256sum) are invoked only on explicitly trusted local artifacts.
mod elf;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
fn fail(s: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, s.into())
}
fn output(cmd: &mut Command) -> Result<String> {
    let o = cmd.output()?;
    if !o.status.success() {
        return Err(fail(format!(
            "command failed: {cmd:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        )));
    }
    String::from_utf8(o.stdout).map_err(|e| fail(e.to_string()))
}
fn utility(name: &str) -> Command {
    let mut c = Command::new(format!("/usr/bin/{name}"));
    c.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C");
    c
}
fn hash(p: &Path) -> Result<String> {
    Ok(output(utility("sha256sum").arg(p))?
        .split_whitespace()
        .next()
        .ok_or_else(|| fail("no SHA"))?
        .into())
}
fn base(name: &str) -> bool {
    matches!(
        name,
        "libc.so.6"
            | "libm.so.6"
            | "libpthread.so.0"
            | "libdl.so.2"
            | "librt.so.1"
            | "ld-linux-x86-64.so.2"
            | "libresolv.so.2"
            | "libutil.so.1"
    )
}
fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
}
fn deps(text: &str) -> Result<BTreeMap<String, PathBuf>> {
    let mut result = BTreeMap::new();
    for line in text.lines() {
        let v: Vec<_> = line.split_whitespace().collect();
        if let Some((name, value)) = line.trim().split_once(" => ") {
            let path = value.rsplit_once(" (0x").map(|(p, _)| p).unwrap_or(value);
            if !path.starts_with('/') || !safe_name(name) {
                return Err(fail(format!("unresolved/unsafe dependency: {line}")));
            }
            result.insert(name.into(), PathBuf::from(path));
        } else if let Some(first) = v.first() {
            if first.starts_with('/') {
                let path = PathBuf::from(first);
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| fail("loader name"))?;
                if !base(name) {
                    return Err(fail(format!("unexpected direct loader row: {line}")));
                }
            } else if !first.starts_with("linux-vdso.so.") {
                return Err(fail(format!("unrecognized loader row: {line}")));
            }
        }
    }
    Ok(result)
}
fn ldd(p: &Path, search: Option<&str>) -> Result<String> {
    let mut c = utility("ldd");
    c.arg(p);
    if let Some(s) = search {
        c.env("LD_LIBRARY_PATH", s);
    }
    output(&mut c)
}
fn rpath(rel: &str) -> &'static str {
    if rel.starts_with("bin/") {
        "$ORIGIN/../lib:$ORIGIN/../lib/occt"
    } else if rel.starts_with("lib/occt/") {
        "$ORIGIN:$ORIGIN/.."
    } else {
        "$ORIGIN/occt:$ORIGIN"
    }
}
fn files(root: &Path, dir: &Path, result: &mut BTreeSet<String>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let p = entry?.path();
        let m = fs::symlink_metadata(&p)?;
        if m.file_type().is_symlink() {
            return Err(fail("bundle contains symlink"));
        }
        if m.is_dir() {
            files(root, &p, result)?;
        } else if m.is_file() {
            result.insert(
                p.strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .ok_or_else(|| fail("non UTF8 path"))?
                    .into(),
            );
        } else {
            return Err(fail("special bundle file"));
        }
    }
    Ok(())
}
fn bundle(host: &Path, geo: &Path, libs: &Path, dest: &Path) -> Result<()> {
    // Refuse overwrite, including incomplete previous bundles. Builder never edits inputs.
    fs::create_dir(dest)?;
    fs::create_dir_all(dest.join("bin"))?;
    fs::create_dir_all(dest.join("lib/occt"))?;
    let search = format!(
        "{}:{}",
        geo.parent()
            .ok_or_else(|| fail("geometry parent"))?
            .display(),
        libs.display()
    );
    let mut all = deps(&ldd(host, Some(&search))?)?;
    all.extend(deps(&ldd(geo, Some(&search))?)?);
    if !all.contains_key("libnarwhal_geometry_core.so")
        || !all.keys().any(|n| n.starts_with("libTK"))
    {
        return Err(fail("host does not link the exact runtime"));
    }
    if fs::canonicalize(&all["libnarwhal_geometry_core.so"])? != fs::canonicalize(geo)? {
        return Err(fail("geometry input does not match host closure"));
    }
    let checker = std::env::current_exe()?;
    all.extend(deps(&ldd(&checker, None)?)?);
    let mut inputs = BTreeMap::new();
    inputs.insert("bin/narwhal-host-bundle".to_string(), checker);

    inputs.insert("bin/narwhal-host".to_string(), host.to_path_buf());
    for (name, path) in all {
        if !base(&name) {
            let sub = if path.starts_with(libs) {
                "lib/occt"
            } else {
                "lib"
            };
            inputs.insert(format!("{sub}/{name}"), path);
        }
    }
    let snapshot = dest.with_extension("inputs");
    fs::create_dir(&snapshot)?;
    let mut sources = String::from(
        "# dev only; binary source revision UNVERIFIED; input SHA256\toutput\tinput\n",
    );
    // Copy and verify every input before any rewriting; originals remain untouched.
    for (rel, src) in &inputs {
        let digest = hash(src)?;
        let to = snapshot.join(rel);
        fs::create_dir_all(to.parent().unwrap())?;
        fs::copy(src, &to)?;
        if hash(&to)? != digest || hash(src)? != digest {
            return Err(fail("input changed during snapshot"));
        }
        let mut perms = fs::metadata(&to)?.permissions();
        perms.set_readonly(true);
        fs::set_permissions(&to, perms)?;
        fs::copy(&to, dest.join(rel))?;
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            dest.join(rel),
            fs::Permissions::from_mode(if rel.starts_with("bin/") {
                0o755
            } else {
                0o644
            }),
        )?;
        sources.push_str(&format!("{digest}\t{rel}\t{}\n", src.display()));
    }
    fs::write(snapshot.join("INPUTS.tsv"), &sources)?;
    for rel in inputs.keys() {
        let p = dest.join(rel);
        let mut b = fs::read(&p)?;
        elf::patch(&mut b, rpath(rel))?;
        fs::write(p, b)?;
    }
    fs::write(dest.join("INPUTS.tsv"), sources)?;
    let mut abi = String::from(
        "Actual packaged ELF version requirements; not a supported-distribution claim.\n",
    );
    for rel in inputs.keys() {
        abi.push_str(&format!("\n--- {rel} ---\n"));
        abi.push_str(&output(
            utility("readelf").arg("--version-info").arg(dest.join(rel)),
        )?);
    }
    fs::write(dest.join("ABI-VERSIONS.txt"), abi)?;

    fs::write(dest.join("BOUNDARY.txt"),"DEVELOPMENT BUNDLE ONLY. Binary source revision UNVERIFIED; see input hashes.\nBundled ELF closure excludes host glibc/loader. Current inputs may require GLIBC_2.44 and CXXABI_1.3.15; this is not older-distribution portability.\nGPU/Vulkan/EGL/ICD, X11/Wayland services and dlopen libraries, fonts, dialogs and data remain HOST boundaries, not qualified here.\nLoader/argument-parser smoke is NOT geometry, openNURBS reader/writer, rendering, licensing or release qualification.\n")?;
    let mut paths = BTreeSet::new();
    files(dest, dest, &mut paths)?;
    let mut manifest = String::new();
    for rel in paths {
        manifest.push_str(&format!("{}\t{rel}\n", hash(&dest.join(&rel))?));
    }
    fs::write(dest.join("SHA256SUMS.tsv"), manifest)?;
    check(dest)
}
fn check(dest: &Path) -> Result<()> {
    let dest = fs::canonicalize(dest)?;
    let mut expected = BTreeSet::new();
    let mut elves = BTreeMap::new();
    for line in fs::read_to_string(dest.join("SHA256SUMS.tsv"))?.lines() {
        let (sha, rel) = line.split_once('\t').ok_or_else(|| fail("bad manifest"))?;
        if rel
            .split('/')
            .any(|s| !safe_name(s) || s == "." || s == "..")
            || !expected.insert(rel.to_string())
        {
            return Err(fail("unsafe/duplicate manifest path"));
        }
        let p = dest.join(rel);
        if fs::symlink_metadata(&p)?.file_type().is_symlink() || hash(&p)? != sha {
            return Err(fail(format!("hash/missing input: {rel}")));
        }
        if rel.starts_with("bin/") || rel.starts_with("lib/") {
            let name = p.file_name().unwrap().to_str().unwrap().to_string();
            if elves.insert(name, p).is_some() {
                return Err(fail("ambiguous library basename"));
            }
        }
    }
    expected.insert("SHA256SUMS.tsv".into());
    let mut actual = BTreeSet::new();
    files(&dest, &dest, &mut actual)?;
    if expected != actual {
        return Err(fail("bundle inventory mismatch"));
    }
    if !elves.contains_key("narwhal-host")
        || !elves.contains_key("libnarwhal_geometry_core.so")
        || !elves.keys().any(|n| n.starts_with("libTK"))
    {
        return Err(fail("missing exact runtime"));
    }
    for p in elves.values() {
        let rel = p.strip_prefix(&dest).unwrap().to_str().unwrap();
        let dyns = output(utility("readelf").arg("-d").arg(p))?;
        let want = format!("[{}]", rpath(rel));
        let runs: Vec<_> = dyns.lines().filter(|l| l.contains("(RUNPATH)")).collect();
        if runs.len() != 1 || !runs[0].contains(&want) || dyns.contains("(RPATH)") {
            return Err(fail(format!("bad per-DSO RUNPATH: {rel}")));
        }
        for (name, resolved) in deps(&ldd(p, None)?)? {
            let resolved = fs::canonicalize(resolved)?;
            if let Some(want) = elves.get(&name) {
                if &resolved != want {
                    return Err(fail(format!(
                        "bundle dependency escaped: {name} -> {}",
                        resolved.display()
                    )));
                }
            } else if !base(&name)
                || !(resolved.starts_with("/usr/lib")
                    || resolved.starts_with("/lib")
                    || resolved.starts_with("/usr/lib64")
                    || resolved.starts_with("/lib64"))
            {
                return Err(fail(format!(
                    "unapproved system dependency: {name} -> {}",
                    resolved.display()
                )));
            }
        }
    }
    // Execute the real binary via env -i, but deliberately stop at its argument
    // parser before any display/GPU setup. Exit 1 is the expected named refusal.
    let o: Output = utility("env")
        .arg("-i")
        .arg(dest.join("bin/narwhal-host"))
        .arg("--bundle-loader-probe")
        .output()?;
    if o.status.code() != Some(1)
        || !String::from_utf8_lossy(&o.stderr)
            .contains("narwhal-host: unknown argument --bundle-loader-probe")
    {
        return Err(fail(format!(
            "clean-env binary probe failed: {:?}: {}",
            o.status,
            String::from_utf8_lossy(&o.stderr)
        )));
    }
    println!("PASS dev ELF closure: {} ELF files, clean-env argument-parser probe; host glibc/GPU boundary, NOT functional/release qualification",elves.len());
    Ok(())
}
/// Executable negative witnesses, with restoration even when an assertion fails.
fn witness(bundle: &Path) -> Result<()> {
    check(bundle)?;
    let bundle = fs::canonicalize(bundle)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| fail(e.to_string()))?
        .as_nanos();
    let relocated = bundle.parent().unwrap().join(format!(
        "T23 relocated with spaces {} {stamp}",
        std::process::id()
    ));
    fs::create_dir(&relocated)?;
    let mut inventory = BTreeSet::new();
    files(&bundle, &bundle, &mut inventory)?;
    for rel in &inventory {
        let to = relocated.join(rel);
        fs::create_dir_all(to.parent().unwrap())?;
        fs::copy(bundle.join(rel), to)?;
    }
    check(&relocated)?;
    let transitive = inventory
        .iter()
        .find(|p| p.starts_with("lib/occt/libTKService-"))
        .ok_or_else(|| fail("witness needs transitive libTKService"))?;
    for rel in ["lib/libnarwhal_geometry_core.so", transitive.as_str()] {
        let removed = relocated.join(rel);
        let saved = relocated
            .parent()
            .unwrap()
            .join(format!("removed-{stamp}.so"));
        fs::rename(&removed, &saved)?;
        let red = check(&relocated);
        let probe = utility("env")
            .arg("-i")
            .arg(relocated.join("bin/narwhal-host"))
            .arg("--bundle-loader-probe")
            .output();
        fs::rename(&saved, &removed)?;
        if red.is_ok() {
            return Err(fail("missing-library checker mutation stayed GREEN"));
        }
        let probe = probe?;
        let name = removed.file_name().unwrap().to_str().unwrap();
        if probe.status.success() || !String::from_utf8_lossy(&probe.stderr).contains(name) {
            return Err(fail(format!(
                "missing library did not fail real clean loader: {}",
                String::from_utf8_lossy(&probe.stderr)
            )));
        }
        println!(
            "RED observed checker+actual loader: {name}: {}",
            String::from_utf8_lossy(&probe.stderr).trim()
        );
        check(&relocated)?;
    }
    fs::remove_dir_all(&relocated)?;
    println!("PASS relocated-with-spaces missing-library witnesses; originals restored");
    Ok(())
}
fn run() -> Result<()> {
    let a: Vec<_> = std::env::args_os().collect();
    match a.get(1).and_then(|s|s.to_str()) {
        Some("bundle") if a.len()==6 => bundle(Path::new(&a[2]),Path::new(&a[3]),Path::new(&a[4]),Path::new(&a[5])),
        Some("check") if a.len()==3 => check(Path::new(&a[2])),
        Some("witness") if a.len()==3 => witness(Path::new(&a[2])),
        _=>Err(fail("usage: narwhal-host-bundle bundle HOST GEOMETRY_SO OCCT_LIB_DIR NEW_DEST | check BUNDLE | witness BUNDLE")),
    }
}
fn main() {
    if let Err(e) = run() {
        eprintln!("bundle: {e}");
        std::process::exit(1);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_dependency_is_red() {
        assert!(deps("libTK.so => not found\n").is_err());
    }
    #[test]
    fn closure_paths() {
        let d=deps("linux-vdso.so.1 (0x123)\nlibTK.so => /tmp/libTK.so (0x1)\n/lib64/ld-linux-x86-64.so.2 (0x2)\n").unwrap();
        assert_eq!(d["libTK.so"], PathBuf::from("/tmp/libTK.so"));
    }
    #[test]
    fn paths_with_spaces() {
        assert_eq!(
            deps("libTK.so => /tmp/path with spaces/libTK.so (0x123)\n").unwrap()["libTK.so"],
            PathBuf::from("/tmp/path with spaces/libTK.so")
        );
    }
    #[test]
    fn boundary_is_narrow() {
        assert!(base("libc.so.6"));
        assert!(!base("libTK.so"));
        assert!(!base("libstdc++.so.6"));
        assert!(!safe_name("../escape"));
    }
    #[test]
    fn every_directory_has_local_runpath() {
        assert_eq!(rpath("lib/occt/libTK.so"), "$ORIGIN:$ORIGIN/..");
        assert_eq!(
            rpath("lib/libnarwhal_geometry_core.so"),
            "$ORIGIN/occt:$ORIGIN"
        );
    }
}
