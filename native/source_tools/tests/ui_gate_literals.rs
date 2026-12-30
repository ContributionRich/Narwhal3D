//! Expected ui-core gate values worked out independently of the code under test.
//!
//! The identity scalars come from the retired Python checker's documented contract
//! (transcript ABI 1, request 40, reply 56, capabilities 7, content ABI 1). Export names
//! are checked against the C header shipped with the crate. Digests are published
//! SHA-256 test vectors, so the receipt for the fixture crate is fully written out.

use narwhal_source_tools::ui_gate::{
    expected_identity, file_digest, source_inventory, ui_core_exports, ui_core_required_source,
    verify_receipt, UI_CORE_LIBRARY_LINUX, UI_CORE_SOURCE_RECEIPT,
};
use serde_json::{json, Map, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

// FIPS 180-2 / NIST CSRC example values.
const SHA256_EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const SHA256_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

struct Scratch(PathBuf);
impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "narwhal-ui-gate-literals-{tag}-{}",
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
fn file_digest_matches_published_sha256_vectors() {
    let s = Scratch::new("vectors");
    let empty = s.0.join("empty");
    let abc = s.0.join("abc");
    write(&empty, b"");
    write(&abc, b"abc");
    assert_eq!(file_digest(&empty).unwrap(), SHA256_EMPTY);
    assert_eq!(file_digest(&abc).unwrap(), SHA256_ABC);
}

#[test]
fn identity_scalars_are_written_out() {
    let identity = expected_identity();
    let obj = identity.as_object().unwrap();
    let keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "content_abi",
            "editor_abi",
            "exports",
            "popup_abi",
            "state_bytes",
            "transcript_abi",
            "transcript_capabilities",
            "transcript_reply_bytes",
            "transcript_request_bytes",
        ]
    );
    assert_eq!(obj["content_abi"], json!(1));
    assert_eq!(obj["editor_abi"], json!(1));
    assert_eq!(obj["popup_abi"], json!(1));
    assert_eq!(obj["state_bytes"], json!(88));
    assert_eq!(obj["transcript_abi"], json!(1));
    assert_eq!(obj["transcript_capabilities"], json!(7));
    assert_eq!(obj["transcript_reply_bytes"], json!(56));
    assert_eq!(obj["transcript_request_bytes"], json!(40));
    assert_eq!(obj["exports"], json!(ui_core_exports()));
}

/// The gate's export set and the C header's function declarations must be the SAME
/// set: an export missing from the header, or a header function the gate does not
/// require, both fail (182 since main's brep_preview / right_dock / gumball_widget /
/// display_panel_layout, the popup paint handle exports and later additions).
#[test]
fn export_set_equals_the_shipped_header() {
    let header = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ui_core/narwhal_ui_core.h");
    let text = fs::read_to_string(&header).unwrap();
    let code = regex::Regex::new(r"(?s)/\*.*?\*/|//[^\n]*")
        .unwrap()
        .replace_all(&text, "");
    let declared: BTreeSet<String> = regex::Regex::new(r"\b(narwhal_\w+)\s*\(")
        .unwrap()
        .captures_iter(&code)
        .map(|c| c[1].to_string())
        .collect();
    let exports = ui_core_exports();
    assert_eq!(exports.len(), 232);
    // The removed view cube's ABI is gone from the export set and the header.
    assert!(
        !exports
            .iter()
            .any(|e| e.starts_with("narwhal_ui_view_cube_")),
        "view cube export left behind"
    );
    assert!(
        !code.contains("narwhal_ui_view_cube_"),
        "view cube declaration left behind"
    );
    // #1307: the axis gizmo's ABI 1 exports are checked here (Rust), not by
    // extending scripts/test_release_ui_core.py's Python export tuple.
    for name in [
        "narwhal_ui_view_gizmo_abi",
        "narwhal_ui_view_gizmo_draw",
        "narwhal_ui_view_gizmo_enabled",
        "narwhal_ui_view_gizmo_hit",
        "narwhal_ui_view_gizmo_layout",
        "narwhal_ui_view_gizmo_set_enabled",
    ] {
        assert!(exports.iter().any(|e| e == name), "missing export {name}");
    }
    let unique: BTreeSet<String> = exports.iter().cloned().collect();
    assert_eq!(unique.len(), exports.len(), "duplicate export");
    let missing: Vec<_> = unique.difference(&declared).collect();
    let unrequired: Vec<_> = declared.difference(&unique).collect();
    assert!(
        missing.is_empty(),
        "exports not declared in narwhal_ui_core.h: {missing:?}"
    );
    assert!(
        unrequired.is_empty(),
        "header functions the gate does not require: {unrequired:?}"
    );
}

/// Fixture crate: every required input holds "abc", plus one extra empty file and build
/// caches that must be ignored. Its receipt is written out by hand, not by the gate.
fn fixture(s: &Scratch) -> (PathBuf, PathBuf) {
    let root = s.0.join("source");
    let crate_dir = root.join("native/ui_core");
    for name in ui_core_required_source() {
        write(&crate_dir.join(&name), b"abc");
    }
    write(&crate_dir.join("extra/notes.txt"), b"");
    write(&crate_dir.join("target/release/ignored.rlib"), b"ignored");
    write(&crate_dir.join("__pycache__/ignored.pyc"), b"ignored");
    let release = s.0.join("target/release");
    write(&release.join(UI_CORE_LIBRARY_LINUX), b"abc");
    (root, release)
}

fn written_out_inputs() -> Map<String, Value> {
    let mut inputs = Map::new();
    for name in ui_core_required_source() {
        inputs.insert(format!("native/ui_core/{name}"), json!(SHA256_ABC));
    }
    inputs.insert("native/ui_core/extra/notes.txt".into(), json!(SHA256_EMPTY));
    inputs
}

#[test]
fn fixture_inventory_matches_written_out_hashes() {
    let s = Scratch::new("inventory");
    let (root, _) = fixture(&s);
    assert_eq!(ui_core_required_source().len(), 185);
    let actual = source_inventory(&root).unwrap();
    assert_eq!(actual.len(), 186);
    assert_eq!(json!(actual), Value::Object(written_out_inputs()));
}

#[test]
fn hand_written_receipt_is_accepted_and_wrong_digests_are_refused() {
    let s = Scratch::new("receipt");
    let (root, release) = fixture(&s);
    let receipt_path = release.join(UI_CORE_SOURCE_RECEIPT);

    let good = json!({ "inputs": written_out_inputs(), "sha256": SHA256_ABC });
    fs::write(&receipt_path, good.to_string()).unwrap();
    assert_eq!(
        verify_receipt(&release, &root, UI_CORE_LIBRARY_LINUX).unwrap(),
        good
    );

    let wrong_binary = json!({ "inputs": written_out_inputs(), "sha256": SHA256_EMPTY });
    fs::write(&receipt_path, wrong_binary.to_string()).unwrap();
    assert!(verify_receipt(&release, &root, UI_CORE_LIBRARY_LINUX).is_err());

    let mut inputs = written_out_inputs();
    inputs.insert("native/ui_core/extra/notes.txt".into(), json!(SHA256_ABC));
    let wrong_input = json!({ "inputs": inputs, "sha256": SHA256_ABC });
    fs::write(&receipt_path, wrong_input.to_string()).unwrap();
    assert!(verify_receipt(&release, &root, UI_CORE_LIBRARY_LINUX).is_err());
}
