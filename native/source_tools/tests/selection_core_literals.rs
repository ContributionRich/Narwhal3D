//! Expected selection-core values worked out independently of the code under test.
//!
//! Digests are published SHA-256 test vectors. The fixture crate's combined source hash
//! was computed outside Rust (Python hashlib over `path\0sha256\n` records), and the
//! export list is read from the crate's own `extern "C"` definitions rather than
//! `EXPECTED_EXPORTS`. The real-artifact test inspects actual Linux and Windows build
//! outputs with readelf/nm and mingw objdump; it is `#[ignore]` because it needs a built
//! `artifacts/selection-core` directory and the cross toolchain:
//!
//! NARWHAL_SELECTION_CORE_ARTIFACTS=artifacts/selection-core \
//!     cargo test --test selection_core_literals -- --ignored

use narwhal_source_tools::selection_core::{
    inspect_artifact, sha256_file, source_aggregate, source_inventory,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

// FIPS 180-2 / NIST CSRC example values.
const SHA256_EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const SHA256_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
// hashlib.sha256(b"".join(p + b"\0" + h + b"\n" for p, h in records)) over the fixture below.
const FIXTURE_AGGREGATE: &str = "143624d1e098d63813f2b9598bd9cd3a9061747b2e1b05fd8cab9b246a90a779";

struct Scratch(PathBuf);
impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "narwhal-selection-literals-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

#[test]
fn sha256_file_matches_published_vectors() {
    let s = Scratch::new("vectors");
    write(&s.0.join("empty"), b"");
    write(&s.0.join("abc"), b"abc");
    assert_eq!(sha256_file(&s.0.join("empty")).unwrap(), SHA256_EMPTY);
    assert_eq!(sha256_file(&s.0.join("abc")).unwrap(), SHA256_ABC);
}

#[test]
fn fixture_source_list_and_aggregate_match_independent_values() {
    let s = Scratch::new("fixture");
    let c = &s.0;
    write(&c.join(".cargo/config.toml"), b"abc");
    write(&c.join("Cargo.lock"), b"");
    write(&c.join("Cargo.toml"), b"abc");
    write(&c.join("rust-toolchain.toml"), b"");
    write(&c.join("src/z.rs"), b"abc");
    write(&c.join("src/lib.rs"), b"abc");
    write(&c.join("src/b/mod.rs"), b"");
    // Not source inputs: non-.rs files under src and anything outside src.
    write(&c.join("src/notes.txt"), b"ignored");
    write(&c.join("README.md"), b"ignored");
    write(&c.join("tests/t.rs"), b"ignored");

    let records = source_inventory(c).unwrap();
    let listed: Vec<(&str, &str)> = records
        .iter()
        .map(|r| (r.path.as_str(), r.sha256.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            (".cargo/config.toml", SHA256_ABC),
            ("Cargo.lock", SHA256_EMPTY),
            ("Cargo.toml", SHA256_ABC),
            ("rust-toolchain.toml", SHA256_EMPTY),
            ("src/b/mod.rs", SHA256_EMPTY),
            ("src/lib.rs", SHA256_ABC),
            ("src/z.rs", SHA256_ABC),
        ]
    );
    assert_eq!(source_aggregate(&records), FIXTURE_AGGREGATE);

    write(&c.join("src/b/mod.rs"), b"abc");
    assert_ne!(
        source_aggregate(&source_inventory(c).unwrap()),
        FIXTURE_AGGREGATE
    );
}

/// Every `extern "C" fn narwhal_*` defined in the selection_core crate sources.
fn source_exports() -> BTreeSet<String> {
    fn walk(dir: &Path, out: &mut BTreeSet<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = fs::read_to_string(&path).unwrap();
                for piece in text.split("extern \"C\" fn ").skip(1) {
                    let name: String = piece
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    if name.starts_with("narwhal_") {
                        out.insert(name);
                    }
                }
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../selection_core/src"),
        &mut out,
    );
    out
}

fn exports_of(record: &Value) -> BTreeSet<String> {
    record["exports"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

#[test]
#[ignore = "needs built Linux and Windows selection-core artifacts and mingw objdump"]
fn real_build_outputs_match_written_out_identity() {
    let dir =
        PathBuf::from(std::env::var("NARWHAL_SELECTION_CORE_ARTIFACTS").expect(
            "set NARWHAL_SELECTION_CORE_ARTIFACTS to an artifacts/selection-core directory",
        ));
    let expected_exports = source_exports();
    assert_eq!(expected_exports.len(), 32);

    let linux = dir.join("linux-x86_64/libnarwhal_selection_core.so");
    let record = inspect_artifact(&linux, "linux-x86_64").unwrap();
    assert_eq!(record["machine"], json!("elf64-x86-64"));
    assert_eq!(record["target"], json!("x86_64-unknown-linux-gnu"));
    assert_eq!(
        record["path"],
        json!("linux-x86_64/libnarwhal_selection_core.so")
    );
    assert_eq!(
        record["dependencies"],
        json!(["ld-linux-x86-64.so.2", "libc.so.6", "libgcc_s.so.1"])
    );
    assert_eq!(exports_of(&record), expected_exports);
    assert_eq!(record["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(record["abi"], json!(1));

    let windows = dir.join("windows-x86_64/narwhal_selection_core.dll");
    let record = inspect_artifact(&windows, "windows-x86_64").unwrap();
    assert_eq!(record["machine"], json!("pe32plus-x86-64"));
    assert_eq!(record["target"], json!("x86_64-pc-windows-gnu"));
    assert_eq!(
        record["path"],
        json!("windows-x86_64/narwhal_selection_core.dll")
    );
    assert_eq!(
        record["dependencies"],
        json!([
            "api-ms-win-core-synch-l1-2-0.dll",
            "bcryptprimitives.dll",
            "kernel32.dll",
            "msvcrt.dll",
            "ntdll.dll",
            "userenv.dll",
            "ws2_32.dll"
        ])
    );
    assert_eq!(record["coff_timestamp"], json!(0));
    assert_eq!(exports_of(&record), expected_exports);
}

#[test]
#[ignore = "requires explicitly staged Linux and Windows artifacts"]
fn required_staged_artifacts_fail_closed_on_missing_or_corrupt_binary() {
    use narwhal_source_tools::selection_core::verify_directory;
    let stage = PathBuf::from(
        std::env::var("NARWHAL_SELECTION_CORE_ARTIFACTS")
            .expect("set NARWHAL_SELECTION_CORE_ARTIFACTS; availability skip is forbidden"),
    );
    let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("selection_core");
    verify_directory(&stage, &crate_dir).expect("real stage must verify first");
    let tmp = Scratch::new("required-real-stage");
    let copy = tmp.0.join("stage");
    fs::create_dir_all(&copy).unwrap();
    for entry in fs::read_dir(&stage).unwrap() {
        let entry = entry.unwrap();
        let dst = copy.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            fs::create_dir_all(&dst).unwrap();
            for file in fs::read_dir(entry.path()).unwrap() {
                let file = file.unwrap();
                fs::copy(file.path(), dst.join(file.file_name())).unwrap();
            }
        } else {
            fs::copy(entry.path(), dst).unwrap();
        }
    }
    for relative in [
        "linux-x86_64/libnarwhal_selection_core.so",
        "windows-x86_64/narwhal_selection_core.dll",
    ] {
        let path = copy.join(relative);
        let bytes = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert!(
            verify_directory(&copy, &crate_dir).is_err(),
            "missing {relative}"
        );
        let mut corrupt = bytes.clone();
        let last = corrupt.len() - 1;
        corrupt[last] ^= 1;
        fs::write(&path, &corrupt).unwrap();
        assert!(
            verify_directory(&copy, &crate_dir).is_err(),
            "corrupt {relative}"
        );
        fs::write(&path, &bytes).unwrap();
        verify_directory(&copy, &crate_dir).expect("restored stage");
    }
}
