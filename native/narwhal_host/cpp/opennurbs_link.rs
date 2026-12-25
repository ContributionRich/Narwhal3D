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
    if target.contains("windows") {
        // Same configuration as the openNURBS build (scripts/build_opennurbs_cross.sh).
        cxx.args(["-UWIN32", "-DUNICODE", "-D_UNICODE", "-mcrtdll=ucrt"]);
    } else {
        cxx.arg("-fPIC");
    }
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
    for (kind, lib) in libs {
        emit_opennurbs_library(kind, lib);
    }
}
