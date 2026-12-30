// SPDX-License-Identifier: GPL-3.0-or-later
//! Link-time policy and bounded build preparation; never changes production sources.
use super::*;
pub fn owned(rel: &str) -> bool {
    matches!(
        rel,
        "bin/narwhal-host" | "bin/narwhal-host-bundle" | "lib/libnarwhal_geometry_core.so"
    )
}
pub fn runpath_ok(path: &Path, rel: &str) -> Result<bool> {
    let text = output(utility("readelf").arg("-d").arg(path))?;
    let runs: Vec<_> = text.lines().filter(|s| s.contains("(RUNPATH)")).collect();
    Ok(runs.len() == 1
        && runs[0].contains(&format!("[{}]", rpath(rel)))
        && !text.contains("(RPATH)"))
}
pub fn dynamic_in_relro(text: &str) -> bool {
    let mut dynamic = None;
    let mut relro = None;
    for line in text.lines() {
        let v: Vec<_> = line.split_whitespace().collect();
        if v.len() >= 6 && matches!(v[0], "DYNAMIC" | "GNU_RELRO") {
            let parse = |i: usize| u64::from_str_radix(v[i].trim_start_matches("0x"), 16).ok();
            if let (Some(start), Some(size)) = (parse(2), parse(5)) {
                if let Some(end) = start.checked_add(size) {
                    if v[0] == "DYNAMIC" {
                        dynamic = Some((start, end));
                    } else {
                        relro = Some((start, end));
                    }
                }
            }
        }
    }
    matches!((dynamic,relro),(Some((d,e)),Some((r,s))) if d>=r && e<=s && e>d)
}
pub fn require_owned(path: &Path, rel: &str) -> Result<()> {
    if !runpath_ok(path, rel)?
        || !dynamic_in_relro(&output(utility("readelf").arg("-lW").arg(path))?)
    {
        return Err(fail(format!("owned ELF requires link-time RUNPATH and dynamic metadata inside RELRO (never rewritten): {rel}")));
    }
    Ok(())
}
pub fn may_rewrite(is_owned: bool, opt_in: bool) -> Result<()> {
    if is_owned {
        return Err(fail("post-link rewriting of owned ELFs is forbidden"));
    }
    if !opt_in {
        return Err(fail("third-party rewrite REFUSED BY DEFAULT; prefer source-built origin-RUNPATH OCCT; explicit --allow-third-party-rewrite is dev fallback only"));
    }
    Ok(())
}
pub fn needed(p: &Path) -> Result<Vec<String>> {
    let text = output(utility("readelf").arg("-d").arg(p))?;
    text.lines()
        .filter(|l| l.contains("(NEEDED)"))
        .map(|l| {
            let name = l
                .split_once('[')
                .and_then(|(_, r)| r.split_once(']'))
                .map(|(n, _)| n)
                .ok_or_else(|| fail("bad NEEDED"))?;
            if !safe_name(name) {
                return Err(fail("unsafe NEEDED"));
            }
            Ok(name.into())
        })
        .collect()
}
/// A library may be dropped only if no DT_NEEDED path from any executable/core
/// root reaches it. This is ELF closure evidence, NOT a proof about dlopen data.
pub fn size_report(root: &Path) -> Result<String> {
    let mut paths = BTreeSet::new();
    files(root, root, &mut paths)?;
    let mut elf_paths = BTreeMap::new();
    for rel in paths
        .iter()
        .filter(|r| r.starts_with("bin/") || r.starts_with("lib/"))
    {
        let name = Path::new(rel)
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        if elf_paths.insert(name, rel.clone()).is_some() {
            return Err(fail("duplicate ELF name"));
        }
    }
    let mut direct = BTreeMap::new();
    for (name, rel) in &elf_paths {
        direct.insert(name.clone(), needed(&root.join(rel))?);
    }
    let mut reachable = BTreeMap::new();
    let mut todo = Vec::new();
    for (name, rel) in &elf_paths {
        if rel.starts_with("bin/") || name == "libnarwhal_geometry_core.so" {
            reachable.insert(name.clone(), "ROOT".into());
            todo.push(name.clone());
        }
    }
    while let Some(name) = todo.pop() {
        for dep in &direct[&name] {
            if elf_paths.contains_key(dep) && !reachable.contains_key(dep) {
                reachable.insert(dep.clone(), name.clone());
                todo.push(dep.clone());
            }
        }
    }
    let mut rows = Vec::new();
    for (name, rel) in &elf_paths {
        if rel.starts_with("lib/") {
            rows.push((
                fs::metadata(root.join(rel))?.len(),
                rel,
                reachable.get(name),
            ));
        }
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
    let mut result = String::from("TOP15_DSOS\nbytes\tpath\treachable_parent\n");
    for (size, rel, parent) in rows.iter().take(15) {
        result.push_str(&format!(
            "{size}\t{rel}\t{}\n",
            parent.map(String::as_str).unwrap_or("UNREACHABLE")
        ));
    }
    result.push_str(&format!(
        "HOST_EXECUTABLE_BYTES\t{}\n",
        fs::metadata(root.join("bin/narwhal-host"))?.len()
    ));
    result.push_str("UNREACHABLE_ELF_CANDIDATES (do not prune dlopen resources from this proof)\n");
    let mut count = 0;
    for (size, rel, parent) in &rows {
        if parent.is_none() {
            count += 1;
            result.push_str(&format!("{size}\t{rel}\n"));
        }
    }
    result.push_str(&format!("COUNT\t{count}\nDIRECT_NEEDED_EDGES\n"));
    for (name, deps) in direct {
        for dep in deps {
            result.push_str(&format!("{name}\t{dep}\n"));
        }
    }
    Ok(result)
}
fn cargo(repo: &Path, work: &Path, libs: &Path, source: &Path) -> Command {
    let mut c = Command::new("cargo");
    c.current_dir(repo)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env("CARGO_BUILD_JOBS", "4")
        .env("CARGO_TARGET_DIR", work.join("target"))
        .env("NARWHAL_OCCT_SOURCE_DIR", source)
        .env("NARWHAL_OCCT_LIB_DIR", libs)
        .env(
            "LD_LIBRARY_PATH",
            format!(
                "{}:{}",
                libs.display(),
                work.join("target/release").display()
            ),
        );
    c
}
/// The bundled host is the shipped release host: optimised, with the exact kernel and the
/// native file dialogs (`narwhal-host --build-features` prints `exact,dialogs;`). A debug or
/// `exact`-only host is a development build and must never be bundled.
pub const HOST_BUILD_ARGS: [&str; 9] = [
    "rustc",
    "--offline",
    "--locked",
    "--release",
    "--bin",
    "narwhal-host",
    "--features",
    "exact,dialogs",
    "--manifest-path",
];
/// Cargo output directory of [`HOST_BUILD_ARGS`].
pub const HOST_PROFILE_DIR: &str = "release";
pub fn link_owned(args: &[std::ffi::OsString]) -> Result<()> {
    let [repo, work, source, libs, on_source, on_build] = args else {
        return Err(fail(
            "build-owned REPO PRIVATE_WORK OCCT_SOURCE OCCT_LIBS OPENNURBS_SOURCE OPENNURBS_BUILD",
        ));
    };
    let (repo, work, source, libs) = (
        Path::new(repo),
        Path::new(work),
        Path::new(source),
        Path::new(libs),
    );
    fs::create_dir_all(work)?;
    if work.join("LINKED-SHA256.tsv").exists() {
        fs::remove_file(work.join("LINKED-SHA256.tsv"))?;
    }
    let linklibs = linker_view(libs, work)?;
    let runtime_search = format!(
        "{}:{}",
        libs.display(),
        work.join("target/release").display()
    );
    let revision = output(
        Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["rev-parse", "HEAD"]),
    )?;
    let status = output(Command::new("git").arg("-C").arg(repo).args([
        "--no-optional-locks",
        "status",
        "--porcelain",
    ]))?;
    fs::write(work.join("SOURCE.txt"),format!("source revision {revision}status (not a latest-source claim):\n{status}\nOCCT source {}\nOCCT libraries {}\n",source.display(),libs.display()))?;
    let geo_rpath = "-Wl,--enable-new-dtags,-rpath,$ORIGIN,-z,relro,-z,now";
    let mut geo = cargo(repo, work, &linklibs, source);
    geo.env("LD_LIBRARY_PATH", &runtime_search);
    geo.args([
        "rustc",
        "--offline",
        "--locked",
        "--release",
        "--lib",
        "--manifest-path",
    ])
    .arg(repo.join("native/geometry_core/Cargo.toml"))
    .args(["--", "-C"])
    .arg(format!("link-arg={geo_rpath}"));
    fs::write(work.join("BUILD-COMMANDS.txt"), format!("{geo:?}\n"))?;
    let status = geo.status()?;
    if !status.success() {
        return Err(fail(format!("geometry link-time build failed: {status}")));
    }
    let geo_path = work.join("target/release/libnarwhal_geometry_core.so");
    require_owned(&geo_path, "lib/libnarwhal_geometry_core.so")?;
    let mut includes = Vec::new();
    for p in fs::read_dir(work.join("target/release/build"))? {
        let p = p?.path().join("out/occt-include");
        if p.is_dir() {
            includes.push(p);
        }
    }
    if includes.len() != 1 {
        return Err(fail("ambiguous geometry-generated OCCT include directory"));
    }
    let mut host = cargo(repo, work, &linklibs, source);
    host.env("LD_LIBRARY_PATH", &runtime_search);
    host.env("NARWHAL_OCCT_INCLUDE_DIR", &includes[0])
        .env("NARWHAL_GEOMETRY_CORE_LIBRARY", &geo_path)
        .env("NARWHAL_GEOMETRY_CORE_DIR", geo_path.parent().unwrap())
        .env("NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE", "1")
        .env("NARWHAL_HOST_REQUIRE_OPENNURBS", "1")
        .env("NARWHAL_OPENNURBS_TREE", on_source)
        .env("NARWHAL_OPENNURBS_BUILD", on_build)
        .args(HOST_BUILD_ARGS)
        .arg(repo.join("native/narwhal_host/Cargo.toml"))
        .args(["--", "-C", "strip=debuginfo", "-C"])
        .arg(format!(
            "link-arg=-Wl,--enable-new-dtags,-rpath,{},-z,relro,-z,now",
            rpath("bin/narwhal-host")
        ))
        .arg("-C")
        .arg(format!("link-arg=-Wl,-rpath-link,{}", libs.display()));
    use std::io::Write;
    writeln!(
        fs::OpenOptions::new()
            .append(true)
            .open(work.join("BUILD-COMMANDS.txt"))?,
        "{host:?}"
    )?;
    let status = host.status()?;
    if !status.success() {
        return Err(fail(format!("host link-time build failed: {status}")));
    }
    let host_path = work
        .join("target")
        .join(HOST_PROFILE_DIR)
        .join("narwhal-host");
    require_owned(&host_path, "bin/narwhal-host")?;
    fs::write(
        work.join("LINKED-SHA256.tsv"),
        format!(
            "{}\tgeometry_core\n{}\tnarwhal-host\n",
            hash(&geo_path)?,
            hash(&host_path)?
        ),
    )?;
    println!("PASS owned source builds: link-time origin RUNPATH, dynamic metadata in RELRO; no post-link rewrite");
    Ok(())
}
pub fn configure_occt(source: &Path, work: &Path) -> Result<()> {
    let mut c = utility("cmake");
    c.arg("-S").arg(source).arg("-B").arg(work).args([
        "-DCMAKE_BUILD_TYPE=Release",
        "-DBUILD_LIBRARY_TYPE=Shared",
        "-DCMAKE_BUILD_WITH_INSTALL_RPATH=ON",
        "-DCMAKE_INSTALL_RPATH=$ORIGIN:$ORIGIN/..",
        "-DCMAKE_INSTALL_RPATH_USE_LINK_PATH=OFF",
        "-DCMAKE_BUILD_RPATH_USE_ORIGIN=ON",
        "-DCMAKE_SHARED_LINKER_FLAGS=-Wl,--enable-new-dtags,-z,relro,-z,now",
        "-DUSE_XLIB=OFF",
        "-DUSE_FREETYPE=OFF",
        "-DUSE_FREEIMAGE=OFF",
        "-DUSE_OPENGL=OFF",
        "-DUSE_TBB=OFF",
        "-DUSE_VTK=OFF",
    ]);
    for module in [
        "FoundationClasses",
        "ModelingData",
        "ModelingAlgorithms",
        "ApplicationFramework",
        "DataExchange",
        "Visualization",
        "Draw",
    ] {
        c.arg(format!("-DBUILD_MODULE_{module}=OFF"));
    }
    c.arg("-DBUILD_ADDITIONAL_TOOLKITS=TKBin;TKFillet;TKOffset;TKDESTEP;TKDEIGES;TKXSBase;TKDE;TKBool;TKHLR;TKMesh;TKBO;TKShHealing;TKGeomAlgo;TKPrim;TKTopAlgo;TKBRep;TKGeomBase;TKG3d;TKG2d;TKMath;TKernel");
    let text = output(&mut c)?;
    fs::write(work.join("configure.log"), text)?;
    println!(
        "Configured private minimal-toolkit OCCT build only, NOT built/qualified: {}",
        work.display()
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn owned_host_is_the_release_host_with_exact_and_dialogs() {
        let at = |flag: &str| HOST_BUILD_ARGS.iter().position(|a| *a == flag);
        assert!(
            at("--release").is_some(),
            "build-owned must build the release profile"
        );
        assert_eq!(HOST_PROFILE_DIR, "release");
        let features = at("--features").expect("features");
        assert_eq!(HOST_BUILD_ARGS[features + 1], "exact,dialogs");
        assert_eq!(HOST_BUILD_ARGS.last(), Some(&"--manifest-path"));
    }
    #[test]
    fn rewrite_is_opt_in_and_never_for_owned() {
        assert!(may_rewrite(false, false).is_err());
        assert!(may_rewrite(false, true).is_ok());
        assert!(may_rewrite(true, true).is_err());
    }
    #[test]
    fn relro_range_is_checked() {
        assert!(dynamic_in_relro(
            " DYNAMIC 0x1 0x1020 0x0 0x20 0x20 RW 0x8\n GNU_RELRO 0x0 0x1000 0x0 0x100 0x100 R 0x1"
        ));
        assert!(!dynamic_in_relro(
            " DYNAMIC 0x1 0x2020 0x0 0x20 0x20 RW 0x8\n GNU_RELRO 0x0 0x1000 0x0 0x100 0x100 R 0x1"
        ));
        assert!(!dynamic_in_relro(""));
    }
}

/// Keep the system C++/GCC runtime pair byte-for-byte, not rewritten. Only these
/// two SONAMEs may lack RUNPATH, and only if every non-glibc dependency is already
/// a direct executable dependency. The checker additionally proves resolution in
/// that executable's actual clean loader context; exact OCCT DSOs get no exemption.
pub fn runtime_leaf(path: &Path, rel: &str, direct_host: &[String]) -> Result<bool> {
    if !matches!(rel, "lib/libstdc++.so.6" | "lib/libgcc_s.so.1") {
        return Ok(false);
    }
    let text = output(utility("readelf").arg("-d").arg(path))?;
    let name = Path::new(rel).file_name().unwrap().to_str().unwrap();
    if !text
        .lines()
        .any(|l| l.contains("(SONAME)") && l.contains(&format!("[{name}]")))
    {
        return Ok(false);
    }
    if text.contains("(RUNPATH)") || text.contains("(RPATH)") {
        return Ok(false);
    }
    Ok(needed(path)?
        .iter()
        .all(|n| base(n) || direct_host.contains(n)))
}

#[cfg(test)]
mod closure_tests {
    use super::*;
    #[test]
    fn unreachable_size_candidate_is_not_confused_with_closure() {
        let dir = std::env::temp_dir().join(format!("t24-size-{}", std::process::id()));
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::create_dir_all(dir.join("lib")).unwrap();
        fs::copy("/usr/bin/true", dir.join("bin/narwhal-host")).unwrap();
        fs::copy("/usr/bin/true", dir.join("lib/unneeded.so")).unwrap();
        let report = size_report(&dir).unwrap();
        fs::remove_dir_all(dir).unwrap();
        assert!(report.contains("COUNT\t1\n") && report.contains("lib/unneeded.so\tUNREACHABLE"));
    }
    #[test]
    fn runtime_exception_does_not_apply_to_exact_dsos() {
        assert!(!runtime_leaf(Path::new("/usr/bin/true"), "lib/occt/libTKernel.so", &[]).unwrap());
    }
}

/// The existing geometry discovery rejects native OCCT's version aliases as
/// ambiguous. A private one-name linker view avoids production/build.rs edits.
/// DT_SONAME is preserved; the original runtime directory remains rpath-link and
/// build-time loader input. No symlink is put in the bundle and no ELF is changed.
pub fn linker_view(libs: &Path, work: &Path) -> Result<PathBuf> {
    let mut plain = Vec::new();
    for p in fs::read_dir(libs)? {
        let p = p?.path();
        let name = p.file_name().unwrap().to_str().unwrap();
        if name.starts_with("libTK") && name.ends_with(".so") {
            plain.push(p);
        }
    }
    if plain.is_empty() {
        return Ok(libs.to_path_buf());
    }
    let view = work.join("occt-link");
    fs::create_dir_all(&view)?;
    for p in plain {
        let to = view.join(p.file_name().unwrap());
        let digest = hash(&p)?;
        if to.exists() {
            if hash(&to)? != digest {
                return Err(fail(
                    "changed native linker input; choose a fresh private work directory",
                ));
            }
        } else {
            fs::copy(&p, &to)?;
        }
        if hash(&to)? != digest || hash(&p)? != digest {
            return Err(fail("OCCT input changed while staging linker view"));
        }
    }
    Ok(view)
}

#[cfg(test)]
mod staging_tests {
    use super::*;
    #[test]
    fn native_version_aliases_become_one_unchanged_linker_input() {
        let dir = std::env::temp_dir().join(format!("t24-link-view-{}", std::process::id()));
        let libs = dir.join("lib");
        let work = dir.join("work");
        fs::create_dir_all(&libs).unwrap();
        fs::copy("/usr/bin/true", libs.join("libTKTest.so")).unwrap();
        fs::copy("/usr/bin/true", libs.join("libTKTest.so.8.0")).unwrap();
        fs::copy("/usr/bin/true", libs.join("libTKTest.so.8.0.1")).unwrap();
        let view = linker_view(&libs, &work).unwrap();
        let count = fs::read_dir(&view).unwrap().count();
        let unchanged =
            hash(&view.join("libTKTest.so")).unwrap() == hash(&libs.join("libTKTest.so")).unwrap();
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(
            count, 1,
            "native version aliases must not reach production discovery"
        );
        assert!(unchanged);
    }
}
