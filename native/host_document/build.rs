// SPDX-License-Identifier: GPL-3.0-or-later
//! Builds the openNURBS glue (cpp/hostdoc.cpp) when the pinned openNURBS is provided:
//! NARWHAL_OPENNURBS_TREE = the hash-checked rhino3dm 8.35.0 source tree and
//! NARWHAL_OPENNURBS_BUILD = its PIC static build (the document observer's inputs). Without
//! them the crate still builds and open/save report "openNURBS glue not built".
use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    geometry_core();
    println!("cargo:rerun-if-changed=cpp/hostdoc.cpp");
    println!("cargo:rerun-if-changed=cpp/display.inc");
    println!("cargo:rerun-if-changed=cpp/annotation.inc");
    println!("cargo:rerun-if-changed=cpp/exact_form.cpp");
    println!("cargo:rerun-if-changed=../brep_writer/main.cpp");
    println!("cargo:rerun-if-env-changed=NARWHAL_OPENNURBS_TREE");
    println!("cargo:rerun-if-env-changed=NARWHAL_OPENNURBS_BUILD");
    println!("cargo:rustc-check-cfg=cfg(has_opennurbs)");
    let (Ok(tree), Ok(build)) = (
        env::var("NARWHAL_OPENNURBS_TREE"),
        env::var("NARWHAL_OPENNURBS_BUILD"),
    ) else {
        return;
    };
    let tree = PathBuf::from(tree);
    let build = PathBuf::from(build);
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let compiler = env::var("CXX").unwrap_or_else(|_| "c++".into());
    let mut objects = Vec::new();
    // hostdoc.cpp (+ display.inc); exact_form.cpp (native/brep_writer's parser, in-process)
    for (source, name) in [
        ("cpp/hostdoc.cpp", "hostdoc.o"),
        ("cpp/exact_form.cpp", "exact_form.o"),
    ] {
        let object = out.join(name);
        let status = Command::new(&compiler)
            .args(["-std=c++17", "-O2", "-fPIC", "-c", "-w"])
            .arg(format!("-I{}", tree.join("src/lib/opennurbs").display()))
            .arg(source)
            .arg("-o")
            .arg(&object)
            .status()
            .expect("run the C++ compiler");
        assert!(status.success(), "{source} failed to compile");
        objects.push(object);
    }
    let archive = out.join("libnhdoc.a");
    let _ = std::fs::remove_file(&archive);
    let status = Command::new("ar")
        .arg("crs")
        .arg(&archive)
        .args(&objects)
        .status()
        .expect("run ar");
    assert!(status.success(), "ar failed");
    println!("cargo:rustc-link-search=native={}", out.display());
    for dir in ["", "freetype263", "zlib", "android_uuid"] {
        println!(
            "cargo:rustc-link-search=native={}",
            build.join(dir).display()
        );
    }
    for lib in [
        "nhdoc",
        "opennurbsStatic",
        "opennurbs_public_freetype",
        "zlib",
        "android_uuid",
    ] {
        println!("cargo:rustc-link-lib=static={lib}");
    }
    println!("cargo:rustc-link-lib=dylib=stdc++");
    println!("cargo:rustc-cfg=has_opennurbs");
}

/// Links native/geometry_core (exact OCCT transform and master summaries) through its C ABI
/// when NARWHAL_GEOMETRY_CORE_DIR names the directory holding libnarwhal_geometry_core.so.
fn geometry_core() {
    println!("cargo:rerun-if-env-changed=NARWHAL_GEOMETRY_CORE_DIR");
    println!("cargo:rustc-check-cfg=cfg(has_geometry_core)");
    let Ok(dir) = env::var("NARWHAL_GEOMETRY_CORE_DIR") else {
        return;
    };
    println!("cargo:rustc-link-search=native={dir}");
    println!("cargo:rustc-link-lib=dylib=narwhal_geometry_core");
    println!("cargo:rustc-link-arg=-Wl,-rpath,{dir}");
    println!("cargo:rustc-cfg=has_geometry_core");
}
