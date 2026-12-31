// SPDX-License-Identifier: GPL-3.0-or-later
//! For a Windows target, compiles packaging/windows/narwhal3d_launcher.rc.in (app icon,
//! version resource, asInvoker/DPI manifest) with MinGW windres and links it into
//! Narwhal3D.exe. A Windows build without windres FAILS: an icon-less launcher is never made.
//! NARWHAL3D_VERSION (the release version) overrides the crate version in the resource.
use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-env-changed=NARWHAL3D_VERSION");
    println!("cargo:rerun-if-env-changed=WINDRES");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let packaging = manifest.join("../../packaging/windows");
    let template = packaging.join("narwhal3d_launcher.rc.in");
    let icon = packaging.join("narwhal3d.ico");
    println!("cargo:rerun-if-changed={}", template.display());
    println!("cargo:rerun-if-changed={}", icon.display());
    let version =
        env::var("NARWHAL3D_VERSION").unwrap_or_else(|_| env::var("CARGO_PKG_VERSION").unwrap());
    let mut numbers: Vec<String> = version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .take(4)
        .map(|s| {
            s.trim_start_matches('0')
                .parse::<u16>()
                .unwrap_or(0)
                .to_string()
        })
        .collect();
    numbers.resize(4, "0".into());
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let icon_path = icon
        .canonicalize()
        .expect("packaging/windows/narwhal3d.ico");
    let rc = fs::read_to_string(&template)
        .expect("narwhal3d_launcher.rc.in")
        .replace(
            "__ICON_PATH__",
            &icon_path.display().to_string().replace('\\', "/"),
        )
        .replace("__VERSION_COMMA__", &numbers.join(","))
        .replace("__VERSION__", &version);
    let rc_file = out.join("launcher.rc");
    fs::write(&rc_file, rc).unwrap();
    let object = out.join("launcher-resources.o");
    let windres = env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".into());
    let status = Command::new(&windres)
        .args(["-O", "coff", "-i"])
        .arg(&rc_file)
        .arg("-o")
        .arg(&object)
        .status()
        .unwrap_or_else(|e| panic!("{windres}: {e} (the launcher needs its icon resource)"));
    assert!(
        status.success(),
        "{windres} failed on {}",
        rc_file.display()
    );
    println!("cargo:rustc-link-arg-bins={}", object.display());
}
