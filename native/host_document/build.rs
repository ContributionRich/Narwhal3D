// SPDX-License-Identifier: GPL-3.0-or-later
//! Builds the openNURBS glue (cpp/hostdoc.cpp) when the pinned openNURBS is provided:
//! NARWHAL_OPENNURBS_TREE = the hash-checked rhino3dm 8.35.0 source tree and
//! NARWHAL_OPENNURBS_BUILD = its PIC static build (the document observer's inputs). Without
//! them the crate still builds and open/save report "openNURBS glue not built".
use std::env;
use std::path::PathBuf;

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
    println!("cargo:rerun-if-changed=../narwhal_host/cpp/opennurbs_link.rs");
    println!("cargo:rerun-if-changed=../narwhal_host/cpp/bounded_read.h");
    build_opennurbs_glue(
        "cpp/hostdoc.cpp",
        "nhdoc",
        &PathBuf::from(&tree),
        &PathBuf::from(&build),
    );
    // exact_form.cpp (native/brep_writer's parser, in-process): its own archive, linked
    // after hostdoc's (the shared helper builds one source per archive).
    build_opennurbs_glue(
        "cpp/exact_form.cpp",
        "nhdocexact",
        &PathBuf::from(tree),
        &PathBuf::from(build),
    );
    println!("cargo:rustc-cfg=has_opennurbs");
}

/// Links native/geometry_core (exact OCCT transform and master summaries) through its C ABI
/// when NARWHAL_GEOMETRY_CORE_DIR names the directory holding libnarwhal_geometry_core.so.
fn geometry_core() {
    println!("cargo:rerun-if-env-changed=NARWHAL_GEOMETRY_CORE_DIR");
    println!("cargo:rerun-if-env-changed=NARWHAL_GEOMETRY_CORE_LIBRARY");
    println!("cargo:rerun-if-env-changed=NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE");
    println!("cargo:rustc-check-cfg=cfg(has_geometry_core)");
    // #1583: a build that names only the library (as the cross builds did) links the
    // directory it lives in; silently compiling the "not linked" fallback shipped a
    // bundle whose every exact operation failed.
    let dir = env::var("NARWHAL_GEOMETRY_CORE_DIR").ok().or_else(|| {
        let lib = PathBuf::from(env::var_os("NARWHAL_GEOMETRY_CORE_LIBRARY")?);
        Some(lib.parent()?.to_str()?.to_owned())
    });
    let Some(dir) = dir.filter(|d| !d.is_empty()) else {
        assert!(
            env::var_os("NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE").is_none(),
            "NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE is set but neither NARWHAL_GEOMETRY_CORE_DIR \
             nor NARWHAL_GEOMETRY_CORE_LIBRARY names the geometry core"
        );
        return;
    };
    println!("cargo:rustc-link-search=native={dir}");
    println!("cargo:rustc-link-lib=dylib=narwhal_geometry_core");
    // Windows finds the DLL beside the .exe; there is no rpath.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{dir}");
    }
    println!("cargo:rustc-cfg=has_geometry_core");
}

include!("../narwhal_host/cpp/opennurbs_link.rs");
