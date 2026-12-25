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
    let target = env::var("TARGET").unwrap();
    let windows = target == MINGW;
    // Mach-O (aarch64/x86_64-apple-darwin): OCCT toolkits and geometry_core are dylibs
    // with @rpath install names; the executable carries the @loader_path rpaths
    // (narwhal_host/build.rs), because a library's rustc-link-arg never reaches it.
    let mach_o = env::var("CARGO_CFG_TARGET_VENDOR").as_deref() == Ok("apple");
    assert!(
        windows || mach_o || env::var("CARGO_CFG_TARGET_OS").unwrap() == "linux",
        "host_scene: Linux, {MINGW} or apple-darwin only"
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
        (
            "x86_64-w64-mingw32-g++".to_string(),
            "x86_64-w64-mingw32-ar".to_string(),
        )
    } else if mach_o {
        (cross_tool("CXX", &target), cross_tool("AR", &target))
    } else {
        ("c++".to_string(), "ar".to_string())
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
    run(Command::new(&cxx)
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
    run(Command::new(&ar)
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
        let mut child = Command::new(&ar)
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
    if mach_o {
        link_mach_o(&libs, &core);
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

/// The target C++ compiler / archiver of a cross build (cc-crate convention:
/// `CXX_<target>` with dashes or underscores, then `TARGET_CXX`, then `CXX`). A cross
/// build must name it: the host `c++` would emit objects of the wrong architecture.
fn cross_tool(name: &str, target: &str) -> String {
    for key in [
        format!("{name}_{target}"),
        format!("{name}_{}", target.replace('-', "_")),
        format!("TARGET_{name}"),
        name.to_string(),
    ] {
        println!("cargo:rerun-if-env-changed={key}");
        if let Ok(value) = env::var(&key) {
            if !value.is_empty() {
                return value;
            }
        }
    }
    panic!("host_scene: cross-building for {target} needs {name}_{target}");
}

/// The `-l` stem of a Mach-O library file name: `libTKernel.dylib` -> `TKernel`. Only the
/// unversioned name links (ld64 has no GNU `-l:file` form, so `+verbatim` cannot be used),
/// which keeps the versioned aliases next to it from being ambiguous.
fn dylib_stem(file_name: &str) -> Option<&str> {
    let stem = file_name.strip_prefix("lib")?.strip_suffix(".dylib")?;
    (!stem.is_empty() && !stem.contains('.')).then_some(stem)
}

/// Mach-O: libc++, the OCCT toolkits and geometry_core by `-l<stem>` from their
/// directories. Runtime lookup is the executable's `@loader_path` rpaths, never these
/// build directories (no absolute build path is embedded).
fn link_mach_o(libs: &str, core: &str) {
    println!("cargo:rustc-link-lib=dylib=c++");
    for name in OCCT {
        let file = PathBuf::from(libs).join(format!("lib{name}.dylib"));
        assert!(file.is_file(), "missing OCCT dylib {}", file.display());
        println!("cargo:rerun-if-changed={}", file.display());
        println!("cargo:rustc-link-lib=dylib={name}");
    }
    println!("cargo:rustc-link-search=native={libs}");
    let core_path = PathBuf::from(core);
    let stem = dylib_stem(core_path.file_name().unwrap().to_str().unwrap())
        .unwrap_or_else(|| panic!("geometry_core must be lib<name>.dylib: {core}"));
    println!(
        "cargo:rustc-link-search=native={}",
        core_path.parent().unwrap().display()
    );
    println!("cargo:rustc-link-lib=dylib={stem}");
}

#[cfg(test)]
mod tests {
    use super::dylib_stem;

    #[test]
    fn dylib_stem_takes_only_unversioned_names() {
        assert_eq!(dylib_stem("libTKernel.dylib"), Some("TKernel"));
        assert_eq!(
            dylib_stem("libnarwhal_geometry_core.dylib"),
            Some("narwhal_geometry_core")
        );
        assert_eq!(dylib_stem("libTKernel.8.0.dylib"), None);
        assert_eq!(dylib_stem("libTKernel.so"), None);
        assert_eq!(dylib_stem("TKernel.dylib"), None);
        assert_eq!(dylib_stem("lib.dylib"), None);
    }
}
