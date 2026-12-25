use std::{env, path::PathBuf, process::Command};
fn run(command: &mut Command) {
    assert!(
        command.status().expect("run SDK tool").success(),
        "SDK tool failed"
    );
}
fn main() {
    for name in ["NARWHAL_OBSERVER_SDK", "NARWHAL_OBSERVER_PIC"] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    for name in ["observer.cpp", "native_sdk.cpp", "observer_abi.h"] {
        println!("cargo:rerun-if-changed={name}");
    }
    let sdk = PathBuf::from(
        env::var_os("NARWHAL_OBSERVER_SDK").expect("set pinned NARWHAL_OBSERVER_SDK"),
    );
    let pic = PathBuf::from(
        env::var_os("NARWHAL_OBSERVER_PIC").expect("set qualified NARWHAL_OBSERVER_PIC"),
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    run(Command::new("c++")
        .args([
            "-std=c++17",
            "-O1",
            "-g0",
            "-fPIC",
            "-fvisibility=hidden",
            "-c",
            "native_sdk.cpp",
            "-I",
        ])
        .arg(sdk.join("src/lib/opennurbs"))
        .arg("-o")
        .arg(out.join("sdk.o")));
    run(Command::new("ar")
        .arg("crs")
        .arg(out.join("libobserver_sdk.a"))
        .arg(out.join("sdk.o")));
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=observer_sdk");
    for (dir, lib) in [
        ("", "opennurbsStatic"),
        ("android_uuid", "android_uuid"),
        ("freetype263", "opennurbs_public_freetype"),
        ("zlib", "zlib"),
    ] {
        println!("cargo:rustc-link-search=native={}", pic.join(dir).display());
        println!("cargo:rustc-link-lib=static={lib}");
    }
    for lib in ["stdc++", "pthread", "dl", "m"] {
        println!("cargo:rustc-link-lib={lib}");
    }
}
