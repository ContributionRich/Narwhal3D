use std::{env, fs, path::PathBuf, process::Command};
fn run(c: &mut Command) {
    assert!(c.status().expect("native tool").success(), "failed: {c:?}");
}
const MINGW: &str = "x86_64-pc-windows-gnu";
const OCCT: [&str; 13] = [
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
];
fn main() {
    let windows = env::var("TARGET").unwrap() == MINGW;
    assert!(
        windows || env::var("CARGO_CFG_TARGET_OS").unwrap() == "linux",
        "host_scene: Linux or {MINGW} only"
    );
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
    let (cxx, ar) = if windows {
        ("x86_64-w64-mingw32-g++", "x86_64-w64-mingw32-ar")
    } else {
        ("c++", "ar")
    };
    let platform: &[&str] = if windows {
        &[
            "-Wa,-mbig-obj",
            "-DOCCT_STATIC_BUILD",
            "-D_USE_MATH_DEFINES",
        ]
    } else {
        &["-fPIC"]
    };
    run(Command::new(cxx)
        .args(platform)
        .args([
            "-std=c++17",
            "-O2",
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
    run(Command::new(ar)
        .arg("crs")
        .arg(out.join("libscene.a"))
        .arg(out.join("scene.o")));
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=scene");
    if windows {
        // Static OCCT and libstdc++ in the .exe (WINDOWS.md); geometry_core is its own DLL.
        // A library's `rustc-link-arg` never reaches the final link, so the toolkits are
        // merged into one archive, which ld rescans until its internal references resolve.
        let merged = out.join("libnarwhal_scene_occt.a");
        let _ = fs::remove_file(&merged);
        let mut script = format!("CREATE {}\n", merged.display());
        for name in OCCT {
            let a = PathBuf::from(&libs).join(format!("lib{name}.a"));
            assert!(a.is_file(), "missing static OCCT {}", a.display());
            println!("cargo:rerun-if-changed={}", a.display());
            script += &format!("ADDLIB {}\n", a.display());
        }
        script += "SAVE\nEND\n";
        let mut child = Command::new(ar)
            .arg("-M")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("archiver");
        std::io::Write::write_all(child.stdin.as_mut().unwrap(), script.as_bytes()).unwrap();
        assert!(
            child.wait().unwrap().success(),
            "merging OCCT archives failed"
        );
        println!("cargo:rustc-link-lib=static:-bundle=narwhal_scene_occt");
        println!("cargo:rustc-link-lib=static:-bundle=stdc++");
        for system in ["ws2_32", "wsock32", "advapi32", "user32", "psapi"] {
            println!("cargo:rustc-link-lib=dylib={system}");
        }
        let core_path = PathBuf::from(&core);
        println!(
            "cargo:rustc-link-search=native={}",
            core_path.parent().unwrap().display()
        );
        println!("cargo:rustc-link-lib=dylib=narwhal_geometry_core");
        return;
    }
    println!("cargo:rustc-link-lib=dylib=stdc++");
    for name in OCCT {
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
