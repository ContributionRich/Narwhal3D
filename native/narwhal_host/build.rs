// SPDX-License-Identifier: GPL-3.0-or-later
//! Builds the openNURBS document reader (cpp/doc3dm.cpp) when the pinned openNURBS is
//! provided: NARWHAL_OPENNURBS_TREE = the hash-checked rhino3dm 8.35.0 source tree and
//! NARWHAL_OPENNURBS_BUILD = its PIC static build (the document observer's inputs). Without
//! them the host still builds, and opening a document reports "reader not built".
use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=cpp/doc3dm.cpp");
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
    let object = out.join("doc3dm.o");
    let compiler = env::var("CXX").unwrap_or_else(|_| "c++".into());
    let status = Command::new(&compiler)
        .args(["-std=c++17", "-O2", "-fPIC", "-c", "-w"])
        .arg(format!("-I{}", tree.join("src/lib/opennurbs").display()))
        .arg("cpp/doc3dm.cpp")
        .arg("-o")
        .arg(&object)
        .status()
        .expect("run the C++ compiler");
    assert!(status.success(), "doc3dm.cpp failed to compile");
    let archive = out.join("libnh3dm.a");
    let _ = std::fs::remove_file(&archive);
    let status = Command::new("ar")
        .arg("crs")
        .arg(&archive)
        .arg(&object)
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
        "nh3dm",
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
