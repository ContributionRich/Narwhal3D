// SPDX-License-Identifier: GPL-3.0-or-later
//! Packs NARWHAL_INSTALL_PAYLOAD (a directory: the bundle) into OUT_DIR/payload.bin, which
//! the installer embeds. Without the variable the payload is empty (unit tests only).
use std::path::Path;

#[path = "src/archive.rs"]
#[allow(dead_code)]
mod archive;

fn main() {
    println!("cargo:rerun-if-env-changed=NARWHAL_INSTALL_PAYLOAD");
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join("payload.bin");
    let bytes = match std::env::var_os("NARWHAL_INSTALL_PAYLOAD") {
        Some(dir) => {
            let dir = Path::new(&dir);
            println!("cargo:rerun-if-changed={}", dir.display());
            let files = archive::collect(dir).expect("NARWHAL_INSTALL_PAYLOAD is not readable");
            for (rel, _) in &files {
                println!("cargo:rerun-if-changed={}", dir.join(rel).display());
            }
            archive::pack(&files).expect("payload")
        }
        None => archive::pack(&[]).unwrap(),
    };
    std::fs::write(out, bytes).unwrap();
}
