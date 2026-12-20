//! Build only the compatibility shim against an already built mirror ABI.
use std::{env, fs, path::PathBuf, process::Command};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let output = PathBuf::from(
        env::args_os()
            .nth(1)
            .ok_or("usage: mirror-shim OUTPUT-DIRECTORY")?,
    );
    fs::create_dir_all(&output)?;
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let sdk =
        PathBuf::from(env::var_os("NARWHAL_MIRROR_SDK").ok_or("NARWHAL_MIRROR_SDK required")?);
    let pic =
        PathBuf::from(env::var_os("NARWHAL_MIRROR_PIC").ok_or("NARWHAL_MIRROR_PIC required")?);
    let python = PathBuf::from(
        env::var_os("NARWHAL_PYTHON_INCLUDE").ok_or("matching NARWHAL_PYTHON_INCLUDE required")?,
    );
    let abi = env::current_exe()?
        .parent()
        .ok_or("executable parent")?
        .join("deps/libnarwhal_document_mirror.so");
    fs::copy(&abi, output.join("libnarwhal_document_mirror.so"))?;
    let mut command = Command::new("c++");
    command
        .args([
            "-std=c++17",
            "-O1",
            "-g0",
            "-fPIC",
            "-shared",
            "-fvisibility=hidden",
            "-Wl,--exclude-libs,ALL",
        ])
        .arg("-I")
        .arg(python)
        .arg("-I")
        .arg(sdk.join("src/bindings"))
        .arg("-I")
        .arg(sdk.join("src/lib/opennurbs"))
        .arg("-I")
        .arg(sdk.join("src/lib/pybind11/include"))
        .arg(root.join("mirror.cpp"))
        .arg("-Wl,--start-group");
    for lib in [
        "libopennurbsStatic.a",
        "android_uuid/libandroid_uuid.a",
        "freetype263/libopennurbs_public_freetype.a",
        "zlib/libzlib.a",
    ] {
        command.arg(pic.join(lib));
    }
    command
        .args(["-Wl,--end-group", "-lpthread", "-ldl", "-lm", "-L"])
        .arg(&output)
        .args(["-lnarwhal_document_mirror", "-Wl,-rpath,$ORIGIN", "-o"])
        .arg(output.join("_narwhal_document_mirror.so"));
    if !command.status()?.success() {
        return Err("shim compiler failed".into());
    }
    Ok(())
}
