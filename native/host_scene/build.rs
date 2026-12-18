use std::{env, fs, path::PathBuf, process::Command};
fn run(c: &mut Command) {
    assert!(c.status().expect("native tool").success(), "failed: {c:?}");
}
fn main() {
    assert_eq!(env::var("CARGO_CFG_TARGET_OS").unwrap(), "linux");
    let inc = env::var("NARWHAL_OCCT_INCLUDE_DIR").expect("OCCT 8.0.1 include directory required");
    let libs = env::var("NARWHAL_OCCT_LIB_DIR").expect("OCCT library directory required");
    let core = env::var("NARWHAL_GEOMETRY_CORE_LIBRARY")
        .expect("qualified geometry_core shared library required");
    for v in [
        "NARWHAL_OCCT_INCLUDE_DIR",
        "NARWHAL_OCCT_LIB_DIR",
        "NARWHAL_GEOMETRY_CORE_LIBRARY",
    ] {
        println!("cargo:rerun-if-env-changed={v}");
    }
    println!("cargo:rerun-if-changed=cpp/scene.cpp");
    println!("cargo:rerun-if-changed={core}");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    run(Command::new("c++")
        .args([
            "-std=c++17",
            "-O2",
            "-fPIC",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-Wno-deprecated-declarations",
            "-isystem",
            &inc,
            "-c",
            "cpp/scene.cpp",
            "-o",
        ])
        .arg(out.join("scene.o")));
    run(Command::new("ar")
        .arg("crs")
        .arg(out.join("libscene.a"))
        .arg(out.join("scene.o")));
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=scene");
    println!("cargo:rustc-link-lib=dylib=stdc++");
    for name in [
        "TKMesh",
        "TKBool",
        "TKBO",
        "TKPrim",
        "TKShHealing",
        "TKTopAlgo",
        "TKGeomAlgo",
        "TKBRep",
        "TKGeomBase",
        "TKG3d",
        "TKG2d",
        "TKMath",
        "TKernel",
    ] {
        let matches: Vec<_> = fs::read_dir(&libs)
            .unwrap()
            .map(|p| p.unwrap().path())
            .filter(|p| {
                let n = p.file_name().unwrap().to_string_lossy();
                n == format!("lib{name}.so")
                    || (n.starts_with(&format!("lib{name}-")) && n.contains(".so."))
            })
            .collect();
        assert_eq!(matches.len(), 1, "ambiguous/missing {name}");
        println!(
            "cargo:rustc-link-lib=dylib:+verbatim={}",
            matches[0].file_name().unwrap().to_str().unwrap()
        );
    }
    println!("cargo:rustc-link-search=native={libs}");
    let core_path = PathBuf::from(&core);
    println!(
        "cargo:rustc-link-search=native={}",
        core_path.parent().unwrap().display()
    );
    println!(
        "cargo:rustc-link-lib=dylib:+verbatim={}",
        core_path.file_name().unwrap().to_str().unwrap()
    );
    println!("cargo:rustc-link-arg=-Wl,-rpath,{libs}");
    println!(
        "cargo:rustc-link-arg=-Wl,-rpath,{}",
        PathBuf::from(core).parent().unwrap().display()
    );
}
