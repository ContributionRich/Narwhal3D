//! Test fixtures: ABI-only stub libraries compiled with `rustc` during the test.
//!
//! A stub exports the ABI function and empty functions under the required names. It is
//! never a real core and is only used to exercise admission: missing exports, a wrong
//! ABI, and lookup order.

use crate::admission::Core;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

pub struct Stub {
    pub abi_symbol: &'static str,
    pub abi: u32,
    pub exports: Vec<&'static str>,
}

impl Stub {
    pub fn complete(core: &Core) -> Self {
        Self {
            abi_symbol: core.abi_symbol,
            abi: core.abi,
            exports: core.exports.to_vec(),
        }
    }
}

/// A fresh private scratch directory for one test.
pub fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "narwhal-startup-fixture-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

/// Compile `stub` into a shared library at `output`.
pub fn build_stub(output: &Path, stub: &Stub) {
    fs::create_dir_all(output.parent().unwrap()).unwrap();
    let mut source = format!(
        "#[no_mangle] pub extern \"C\" fn {}() -> u32 {{ {} }}\n",
        stub.abi_symbol, stub.abi
    );
    for name in &stub.exports {
        writeln!(source, "#[no_mangle] pub extern \"C\" fn {name}() {{}}").unwrap();
    }
    let file = output.with_extension("stub.rs");
    fs::write(&file, source).unwrap();
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let status = std::process::Command::new(rustc)
        .args([
            "--crate-name",
            "admission_stub",
            "--edition",
            "2021",
            "--crate-type",
            "cdylib",
            "-C",
            "opt-level=0",
            "-o",
        ])
        .arg(output)
        .arg(&file)
        .status()
        .expect("rustc is required to build admission stubs");
    assert!(
        status.success(),
        "could not build stub {}",
        output.display()
    );
    fs::remove_file(file).unwrap();
}
