//! Expected values written out independently of the constants they check.
//!
//! The hashes below were copied from the retired Python stager
//! (scripts/stage_document_observer.py, narwhal3d/native_document_observer.py and
//! narwhal3d/native_document_adapter.py on main) and re-derived with `sha256sum`
//! over the pinned rhino3dm-8.35.0 sdist and the stock Linux `_rhino3dm` extension.
//! A change to any pinned identity must update this file by hand.

use compact_observer_check::staging::{
    self, HOST_LINUX_X86_64, HOST_WINDOWS_X86_64, LIFETIME_CHECKS, SDIST_SHA256,
    SNAPSHOT_HOST_LINUX_X86_64,
};
use serde_json::json;
use std::collections::BTreeMap;

const EXPECTED_SDIST: &str = "8315ec0c177ad4c69e8cc4e6d331c584110e8e8cc9bad294f121f18b4b7ec81a";
const EXPECTED_LINUX_HOST: &str =
    "d5fed4447838a0645bfc82cf6ccc684e1c6ca6d4568533e044adf9754de169d4";
const EXPECTED_WINDOWS_HOST: &str =
    "1b59225812361ffd89e48eb1caf64a9f505aa1613da2058479b0b766fa976ce7";
const EXPECTED_SNAPSHOT_LINUX_HOST: &str =
    "6a6f8e6df1e62a1ff77275ba74b53a4113a55ed23e697404b8e1f29dbb1df98f";

#[test]
fn pinned_rhino3dm_identities_match_written_out_hashes() {
    assert_eq!(SDIST_SHA256, EXPECTED_SDIST);
    assert_eq!(HOST_LINUX_X86_64, EXPECTED_LINUX_HOST);
    assert_eq!(HOST_WINDOWS_X86_64, EXPECTED_WINDOWS_HOST);
    assert_eq!(SNAPSHOT_HOST_LINUX_X86_64, EXPECTED_SNAPSHOT_LINUX_HOST);
}

#[test]
fn host_selection_returns_the_written_out_hashes() {
    assert_eq!(
        staging::hosts(),
        BTreeMap::from([
            ("linux-x86_64", EXPECTED_LINUX_HOST),
            ("windows-x86_64", EXPECTED_WINDOWS_HOST),
        ])
    );
    assert_eq!(
        staging::selected_host("linux-x86_64", "stock").unwrap(),
        EXPECTED_LINUX_HOST
    );
    assert_eq!(
        staging::selected_host("windows-x86_64", "stock").unwrap(),
        EXPECTED_WINDOWS_HOST
    );
    assert_eq!(
        staging::selected_host("linux-x86_64", "snapshot").unwrap(),
        EXPECTED_SNAPSHOT_LINUX_HOST
    );
    assert!(staging::selected_host("windows-x86_64", "snapshot").is_err());
}

#[test]
fn lifetime_check_list_matches_written_out_list() {
    let expected = [
        ("control", "GREEN"),
        ("history", "GREEN"),
        ("observer", "GREEN"),
        ("loader", "GREEN"),
        ("registry", "GREEN"),
        ("unload", "GREEN"),
        ("capability", "GREEN"),
        ("mutation-retention", "RED"),
        ("mutation-premature", "RED"),
        ("mutation-copy", "RED"),
        ("mutation-unload", "RED"),
    ];
    assert_eq!(LIFETIME_CHECKS, &expected[..]);
    assert_eq!(
        staging::lifetime_checks_json(),
        json!({
            "control": "GREEN", "history": "GREEN", "observer": "GREEN",
            "loader": "GREEN", "registry": "GREEN", "unload": "GREEN",
            "capability": "GREEN", "mutation-retention": "RED",
            "mutation-premature": "RED", "mutation-copy": "RED", "mutation-unload": "RED"
        })
    );
}

#[test]
fn sha256_helpers_match_published_test_vectors() {
    // FIPS 180-2 / NIST CSRC example values.
    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    assert_eq!(staging::sha256_bytes(b""), EMPTY);
    assert_eq!(staging::sha256_bytes(b"abc"), ABC);

    let dir = std::env::temp_dir().join(format!("nw-observer-sha-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let empty = dir.join("empty");
    let abc = dir.join("abc");
    std::fs::write(&empty, b"").unwrap();
    std::fs::write(&abc, b"abc").unwrap();
    let results = (staging::sha256_file(&empty), staging::sha256_file(&abc));
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(results.0.unwrap(), EMPTY);
    assert_eq!(results.1.unwrap(), ABC);
}
