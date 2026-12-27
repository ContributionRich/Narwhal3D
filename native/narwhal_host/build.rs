// SPDX-License-Identifier: GPL-3.0-or-later
//! Builds the openNURBS document reader (cpp/doc3dm.cpp) when the pinned openNURBS is
//! provided: NARWHAL_OPENNURBS_TREE = the hash-checked rhino3dm 8.35.0 source tree and
//! NARWHAL_OPENNURBS_BUILD = its PIC static build (the document observer's inputs). Without
//! them the host still builds, and opening a document reports "reader not built".
use std::env;
use std::path::PathBuf;

fn main() {
    // Mach-O exact host: geometry_core and the OCCT dylibs have @rpath install names and
    // ship next to the executable (geometry_core) and in occt/ (docs/macos-build.md).
    // host_scene cannot add these itself: a library's rustc-link-arg never reaches the
    // final link. No build directory is embedded.
    if env::var("CARGO_CFG_TARGET_VENDOR").as_deref() == Ok("apple")
        && env::var_os("CARGO_FEATURE_EXACT").is_some()
    {
        for rpath in ["@loader_path", "@loader_path/occt"] {
            println!("cargo:rustc-link-arg-bins=-Wl,-rpath,{rpath}");
        }
    }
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
    println!("cargo:rerun-if-changed=../narwhal_host/cpp/opennurbs_link.rs");
    println!("cargo:rerun-if-changed=../narwhal_host/cpp/bounded_read.h");
    build_opennurbs_glue(
        "cpp/doc3dm.cpp",
        "nh3dm",
        &PathBuf::from(tree),
        &PathBuf::from(build),
    );
    println!("cargo:rustc-cfg=has_opennurbs");
}

include!("../narwhal_host/cpp/opennurbs_link.rs");
