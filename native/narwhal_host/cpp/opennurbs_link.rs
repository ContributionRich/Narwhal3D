// SPDX-License-Identifier: GPL-3.0-or-later
// Shared by native/narwhal_host/build.rs and native/host_document/build.rs (`include!`):
// compiles one openNURBS glue source for the cargo TARGET and links it with the pinned
// openNURBS static build made by scripts/build_opennurbs_cross.sh. Targets: Linux,
// x86_64-pc-windows-gnu (MinGW-w64, UCRT) and aarch64/x86_64-apple-darwin (osxcross). The toolchain comes
// from CXX_<target> / AR_<target> (cc-crate convention), then TARGET_CXX / CXX, else the
// MinGW defaults for Windows and the host tools for native builds.

/// Libraries the glue links for `target`, after the glue archive itself.
fn opennurbs_libraries(target: &str) -> Result<Vec<(&'static str, &'static str)>, String> {
    let mut libs = vec![("static", "opennurbsStatic"), ("static", "zlib")];
    if target.contains("-linux-") {
        libs.extend([
            ("static", "opennurbs_public_freetype"),
            ("static", "android_uuid"),
            ("dylib", "stdc++"),
        ]);
    } else if target.ends_with("-apple-darwin") {
        // The Darwin openNURBS build has no freetype or android_uuid subprojects (it uses
        // the system font and UUID APIs); libc++ is the platform C++ runtime.
        libs.push(("dylib", "c++"));
    } else if target == "x86_64-pc-windows-gnu" {
        // libstdc++ statically (the .exe ships no MinGW runtime DLLs); then the Win32
        // file/UUID/font APIs openNURBS calls on Windows, and ucrt for its *_s_l family.
        libs.push(("static:-bundle", "stdc++"));
        libs.extend(
            [
                "ucrt", "shlwapi", "usp10", "rpcrt4", "uuid", "shell32", "ole32", "advapi32",
                "dwrite", "gdi32",
            ]
            .map(|l| ("dylib", l)),
        );
    } else {
        return Err(format!("openNURBS glue: target not supported: {target}"));
    }
    Ok(libs)
}

fn opennurbs_tool(name: &str, target: &str, host: &str) -> String {
    for key in [
        format!("{name}_{target}"),
        format!("{name}_{}", target.replace('-', "_")),
        format!("TARGET_{name}"),
        name.to_string(),
    ] {
        println!("cargo:rerun-if-env-changed={key}");
        if let Ok(value) = std::env::var(&key) {
            if !value.is_empty() {
                return value;
            }
        }
    }
    if target == "x86_64-pc-windows-gnu" {
        return format!(
            "x86_64-w64-mingw32-{}",
            if name == "CXX" { "g++" } else { "ar" }
        );
    }
    assert_eq!(
        target, host,
        "cross-building the openNURBS glue needs {name}_{target}"
    );
    if name == "CXX" { "c++" } else { "ar" }.into()
}

/// Rust rejects repeated explicit modifiers for one native library, even identical
/// ones. host_document compiles two glue archives in the same build script.
fn emit_opennurbs_library(kind: &str, lib: &str) {
    if kind == "static:-bundle" && lib == "stdc++" {
        static STDCXX: std::sync::Once = std::sync::Once::new();
        STDCXX.call_once(|| println!("cargo:rustc-link-lib={kind}={lib}"));
    } else {
        println!("cargo:rustc-link-lib={kind}={lib}");
    }
}

/// The compiler options shared by the glue and the patched openNURBS sources.
fn opennurbs_target_flags(target: &str) -> Vec<&'static str> {
    if target.contains("windows") {
        // Same configuration as the openNURBS build (scripts/build_opennurbs_cross.sh).
        vec!["-UWIN32", "-DUNICODE", "-D_UNICODE", "-mcrtdll=ucrt"]
    } else {
        vec!["-fPIC"]
    }
}

/// The prebuilt library with the patched reader objects.
const OPENNURBS_PATCHED: &str = "nhopennurbs";

fn run_opennurbs_tool(command: &mut std::process::Command, what: &str) {
    let status = command
        .status()
        .unwrap_or_else(|e| panic!("{what}: {:?}: {e}", command.get_program()));
    assert!(status.success(), "{what} failed");
}

/// Applies rhino3dm_patches/reader/*.patch (checks for damaged .3dm files) to copies of the
/// openNURBS sources in OUT_DIR and compiles the changed files. The result is a copy of the
/// prebuilt library in OUT_DIR, lib`OPENNURBS_PATCHED`.a, in which the stock objects of these
/// files are replaced, so the checks do not depend on how that library was built or on the
/// link order. The source tree and the prebuilt library are not modified.
fn build_opennurbs_reader_patches(
    tree: &std::path::Path,
    prebuilt: &std::path::Path,
    out: &std::path::Path,
    target: &str,
    host: &str,
) {
    use std::process::Command;
    let manifest = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo"));
    let patches = manifest.join("../../rhino3dm_patches/reader");
    println!("cargo:rerun-if-changed={}", patches.display());
    let mut files: Vec<_> = std::fs::read_dir(&patches)
        .unwrap_or_else(|e| panic!("{}: {e}", patches.display()))
        .map(|entry| entry.expect("patch folder").path())
        .filter(|path| path.extension().is_some_and(|e| e == "patch"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no patches in {}", patches.display());
    let stock = tree.join("src/lib/opennurbs");
    let dir = out.join("opennurbs-reader");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("patched source folder");
    let mut sources = std::collections::BTreeSet::new();
    for file in &files {
        println!("cargo:rerun-if-changed={}", file.display());
        let text = std::fs::read_to_string(file).expect("read patch");
        for name in text.lines().filter_map(|l| l.strip_prefix("+++ b/")) {
            let name = name.split('\t').next().unwrap_or(name).trim();
            if stock.join(name).is_file() && !dir.join(name).exists() {
                std::fs::copy(stock.join(name), dir.join(name)).expect("copy openNURBS source");
            }
            if name.ends_with(".cpp") {
                sources.insert(name.to_string());
            }
        }
        // --fuzz=0: a patch for a different source revision is an error, not a guess.
        let mut patch = Command::new("patch");
        patch
            .args(["-s", "-p1", "--fuzz=0", "-d"])
            .arg(&dir)
            .arg("-i")
            .arg(file);
        run_opennurbs_tool(&mut patch, &format!("applying {}", file.display()));
    }
    let cxx = opennurbs_tool("CXX", target, host);
    let compile = |name: &str| {
        let mut command = Command::new(&cxx);
        command
            .args(["-std=gnu++17", "-O2", "-c", "-w"])
            .args(["-DMY_ZCALLOC", "-DON_CMAKE_BUILD"])
            .args(["-DON_COMPILING_OPENNURBS", "-DZ_PREFIX"])
            .args(opennurbs_target_flags(target));
        if target.contains("windows") {
            command.arg("-Wa,-mbig-obj");
        }
        // openNURBS error messages contain __FILE__: no build folder may be in the binary.
        command
            .arg(format!("-ffile-prefix-map={}=opennurbs", dir.display()))
            .arg(format!("-ffile-prefix-map={}=opennurbs", stock.display()))
            .arg(format!("-I{}", stock.display()))
            .arg(format!("-I{}", stock.join("zlib").display()))
            .arg(format!("-I{}", stock.join("android_uuid").display()))
            .arg(dir.join(name))
            .arg("-o")
            .arg(dir.join(format!("{name}.o")));
        run_opennurbs_tool(&mut command, &format!("compiling the patched {name}"));
    };
    let jobs = std::env::var("NUM_JOBS")
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(1)
        .max(1);
    let sources: Vec<String> = sources.into_iter().collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..jobs.min(sources.len()) {
            scope.spawn(|| {
                while let Some(name) =
                    sources.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    compile(name);
                }
            });
        }
    });
    let lib = out.join(format!("lib{OPENNURBS_PATCHED}.a"));
    std::fs::copy(prebuilt, &lib).expect("copy the openNURBS library");
    let ar = opennurbs_tool("AR", target, host);
    let listing = Command::new(&ar)
        .arg("t")
        .arg(&lib)
        .output()
        .expect("list the openNURBS library");
    assert!(listing.status.success(), "listing {} failed", lib.display());
    let listing = String::from_utf8_lossy(&listing.stdout).into_owned();
    // CMake names an object `<source>.o`, or `<source>.obj` for Windows.
    let stock_members: Vec<&str> = sources
        .iter()
        .map(|name| {
            let mut members = listing.lines().map(str::trim).filter(|member| {
                member
                    .strip_prefix(name.as_str())
                    .is_some_and(|rest| rest == ".o" || rest == ".obj")
            });
            match (members.next(), members.next()) {
                (Some(member), None) => member,
                _ => panic!("{name}: not exactly one object in {}", prebuilt.display()),
            }
        })
        .collect();
    let mut remove = Command::new(&ar);
    remove.arg("d").arg(&lib).args(stock_members);
    run_opennurbs_tool(&mut remove, "removing the stock openNURBS objects");
    let mut add = Command::new(&ar);
    add.arg("rs").arg(&lib);
    add.args(sources.iter().map(|name| dir.join(format!("{name}.o"))));
    run_opennurbs_tool(&mut add, "adding the patched openNURBS objects");
}

/// Compiles `source` into lib`archive`.a and emits the link lines. `tree` and `build` are
/// NARWHAL_OPENNURBS_TREE / NARWHAL_OPENNURBS_BUILD.
fn build_opennurbs_glue(
    source: &str,
    archive: &str,
    tree: &std::path::Path,
    build: &std::path::Path,
) {
    use std::process::Command;
    let target = std::env::var("TARGET").expect("TARGET");
    let host = std::env::var("HOST").expect("HOST");
    let libs = opennurbs_libraries(&target).unwrap_or_else(|e| panic!("{e}"));
    let header = tree.join("src/lib/opennurbs/opennurbs.h");
    assert!(
        header.is_file(),
        "openNURBS header missing: {}",
        header.display()
    );
    let dir_of = |lib: &str| match lib {
        "zlib" => build.join("zlib"),
        "android_uuid" => build.join("android_uuid"),
        "opennurbs_public_freetype" => build.join("freetype263"),
        _ => build.to_path_buf(),
    };
    for &(kind, lib) in &libs {
        if kind == "static" && lib != "stdc++" {
            let path = dir_of(lib).join(format!("lib{lib}.a"));
            assert!(
                path.is_file(),
                "openNURBS archive missing: {}",
                path.display()
            );
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let object = out.join(format!("{archive}.o"));
    let mut cxx = Command::new(opennurbs_tool("CXX", &target, &host));
    cxx.args(["-std=c++17", "-O2", "-c", "-w"]);
    cxx.args(opennurbs_target_flags(&target));
    let status = cxx
        .arg(format!("-I{}", tree.join("src/lib/opennurbs").display()))
        .arg(source)
        .arg("-o")
        .arg(&object)
        .status()
        .expect("run the target C++ compiler");
    assert!(status.success(), "{source} failed to compile");
    let lib = out.join(format!("lib{archive}.a"));
    let _ = std::fs::remove_file(&lib);
    let status = Command::new(opennurbs_tool("AR", &target, &host))
        .arg("crs")
        .arg(&lib)
        .arg(&object)
        .status()
        .expect("run the target archiver");
    assert!(status.success(), "archiving {source} failed");
    println!("cargo:rustc-link-search=native={}", out.display());
    for dir in ["", "freetype263", "zlib", "android_uuid"] {
        println!(
            "cargo:rustc-link-search=native={}",
            build.join(dir).display()
        );
    }
    println!("cargo:rustc-link-lib=static={archive}");
    // Once per build script: host_document builds two glue archives, and rustc refuses a
    // library named twice with link modifiers (`static:-bundle=stdc++` on Windows).
    static LIBS_EMITTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if LIBS_EMITTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let prebuilt = build.join("libopennurbsStatic.a");
    build_opennurbs_reader_patches(tree, &prebuilt, &out, &target, &host);
    for (kind, lib) in libs {
        let patched = lib == "opennurbsStatic";
        emit_opennurbs_library(kind, if patched { OPENNURBS_PATCHED } else { lib });
    }
}
