//! UI asset admission contracts: safe_name, read_input, asset_inventory, asset_destination
//! and the JSON dispatch boundary. Real temporary-filesystem effects are exercised through
//! the production library functions; mutants go RED before restoration goes GREEN.
use narwhal_source_tools::ui_asset_admission::{
    asset_destination, asset_inventory, dispatch, read_input, safe_name,
};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
fn root() -> PathBuf {
    if let Some(p) = std::env::var_os("NARWHAL_SOURCE_TEST_ROOT") {
        return p.into();
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}
fn scratch() -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "ui-asset-admission-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&p).unwrap();
    p
}
#[test]
fn safe_name_admits_authored_asset_paths() {
    for good in [
        "narwhal3d/icons/narwhal-box.png",
        "artwork/icons/3dface.png",
        "artwork/Logo/narwhal.png",
        "narwhal3d/icons/v4-panel-ai-assistant.png",
    ] {
        safe_name(good).unwrap_or_else(|e| panic!("{good}: {e}"));
    }
}
#[test]
fn safe_name_refuses_unsafe_spellings() {
    for bad in [
        "../escape",
        "/absolute",
        "a/../../escape",
        "a\\\\b",
        "C:/escape",
        "a//b",
        "More_Data\u{2f}private.png",
        "source/vendor/font.woff2",
        "bug_reports\u{2f}BUG_REPORTS.md",
        "assets/model.3dm",
        "source/mod.pyc",
        "assets/.env",
        "",
        "a/./b",
        "a/../b",
        "../a",
    ] {
        assert!(safe_name(bad).is_err(), "{bad} must be refused");
    }
}
#[test]
fn asset_destination_maps_roots_exactly() {
    assert_eq!(
        asset_destination("narwhal3d/icons/narwhal-box.png"),
        "assets/icons/narwhal-box.png"
    );
    assert_eq!(
        asset_destination("artwork/icons/3dface.png"),
        "assets/artwork/icons/3dface.png"
    );
    assert_eq!(
        asset_destination("launch/narwhal3d.png"),
        "assets/branding/narwhal3d.png"
    );
    assert_eq!(
        asset_destination("blender_patches/narwhal3d_app_icon.svg"),
        "assets/branding/narwhal3d_app_icon.svg"
    );
}
#[cfg(unix)]
#[test]
fn read_input_refuses_symlink_ancestors_above_and_within_root() {
    let base = scratch();
    let real = base.join("real");
    let repo = real.join("repo");
    let actual = repo.join("actual");
    fs::create_dir_all(&actual).unwrap();
    fs::write(repo.join("safe.png"), b"asset bytes").unwrap();
    fs::write(actual.join("nested.png"), b"nested").unwrap();
    // Baseline through the real path succeeds.
    assert_eq!(read_input(&repo, "safe.png").unwrap(), b"asset bytes");
    // A symlinked intermediate directory inside the root is refused.
    std::os::unix::fs::symlink(&actual, repo.join("linkdir")).unwrap();
    let err = read_input(&repo, "linkdir/nested.png").unwrap_err();
    assert!(err.contains("symlink"), "{err}");
    // A symlinked ancestor above the root is refused too: the complete
    // ancestry is walked, not just leaf..root. The repo directory reached
    // through the link is itself an ordinary directory (not a symlink).
    let link = base.join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let linked_root = link.join("repo");
    assert!(!linked_root.is_symlink());
    let err = read_input(&linked_root, "safe.png").unwrap_err();
    assert!(err.contains("symlink"), "{err}");
    let err = dispatch(
        &json!({"kind": "read_input", "root": linked_root.to_string_lossy(), "rel": "safe.png"}),
    )
    .unwrap_err();
    assert!(err.contains("symlink"), "{err}");
    let _ = fs::remove_file(repo.join("linkdir"));
    let _ = fs::remove_file(&link);
    let _ = fs::remove_dir_all(&base);
}
#[test]
fn dispatch_refuses_malformed_requests() {
    let malformed: Vec<Value> = vec![
        json!(null),
        json!([]),
        json!("read_input"),
        json!({}),
        json!({"kind": 123}),
        json!({"kind": "nope"}),
        json!({"kind": "safe_name"}),
        json!({"kind": "safe_name", "name": 123}),
        json!({"kind": "safe_name", "name": null}),
        json!({"kind": "read_input", "rel": 123}),
        json!({"kind": "read_input", "root": 123, "rel": "safe.png"}),
        json!({"kind": "read_input", "root": null, "rel": "safe.png"}),
        json!({"kind": "asset_destination"}),
        json!({"kind": "asset_destination", "rel": ["x"]}),
    ];
    for request in &malformed {
        assert!(
            dispatch(request).is_err(),
            "malformed request must be refused: {request}"
        );
    }
}
#[cfg(unix)]
#[test]
fn read_input_reads_and_refuses_symlink_missing_unsafe() {
    let dir = scratch();
    let safe = dir.join("safe.png");
    fs::write(&safe, b"asset bytes").unwrap();
    let linked = dir.join("linked.png");
    std::os::unix::fs::symlink(&safe, &linked).unwrap();
    assert_eq!(read_input(&dir, "safe.png").unwrap(), b"asset bytes");
    let err = read_input(&dir, "linked.png").unwrap_err();
    assert!(err.contains("symlink"), "{err}");
    let err = read_input(&dir, "missing.png").unwrap_err();
    assert!(err.contains("missing"), "{err}");
    let err = read_input(&dir, "../escape").unwrap_err();
    assert!(err.contains("unsafe"), "{err}");
    let _ = fs::remove_dir_all(&dir);
}
#[test]
fn real_asset_inventory_covers_roots() {
    let root = root();
    let assets = asset_inventory(&root).expect("real asset inventory");
    assert!(assets.len() > 2000, "expected >2000 authored assets");
    assert!(
        assets.contains_key("narwhal3d/icons/narwhal-box.png")
            || assets.contains_key("narwhal3d/icons/generated-add-clipping-plane.png")
    );
    assert!(
        assets.contains_key("artwork/icons/3dface.png")
            || assets.contains_key("artwork/Logo/narwhal.png")
    );
    for rel in assets.keys() {
        safe_name(rel).unwrap_or_else(|e| panic!("{rel}: {e}"));
    }
}
#[test]
fn tracked_asset_omission_is_refused_even_if_unused() {
    let dir = scratch();
    // Init a minimal git repo, track one PNG, then delete it: inventory must refuse.
    Command::new("git")
        .args(["init", "-q"])
        .current_dir(&dir)
        .status()
        .unwrap();
    Command::new("git")
        .args(["config", "user.email", "test@test"])
        .current_dir(&dir)
        .status()
        .unwrap();
    Command::new("git")
        .args(["config", "user.name", "test"])
        .current_dir(&dir)
        .status()
        .unwrap();
    let assets_dir = dir.join("narwhal3d/icons");
    fs::create_dir_all(&assets_dir).unwrap();
    fs::create_dir_all(dir.join("artwork/icons")).unwrap();
    fs::create_dir_all(dir.join("artwork/Logo")).unwrap();
    fs::create_dir_all(dir.join("launch")).unwrap();
    fs::create_dir_all(dir.join("blender_patches")).unwrap();
    fs::write(assets_dir.join("unused.png"), b"PNG").unwrap();
    fs::write(dir.join("launch/narwhal3d.png"), b"PNG").unwrap();
    fs::write(
        dir.join("blender_patches/narwhal3d_app_icon.svg"),
        b"<svg/>",
    )
    .unwrap();
    Command::new("git")
        .args(["add", "narwhal3d/icons/unused.png"])
        .current_dir(&dir)
        .status()
        .unwrap();
    // Present: inventory succeeds.
    asset_inventory(&dir).unwrap();
    // Deletion: the tracked asset is now missing → refusal.
    fs::remove_file(assets_dir.join("unused.png")).unwrap();
    let err = asset_inventory(&dir).unwrap_err();
    assert!(
        err.contains("tracked asset missing"),
        "expected tracked asset missing refusal, got: {err}"
    );
    let _ = fs::remove_dir_all(&dir);
}
#[test]
fn dispatch_boundary_handles_all_kinds() {
    let root = root();
    let root_str = root.to_string_lossy().to_string();
    let safe = dispatch(
        &json!({"kind": "safe_name", "root": root_str, "name": "narwhal3d/icons/narwhal-box.png"}),
    )
    .unwrap();
    assert!(safe["ok"] == true);
    let bad = dispatch(&json!({"kind": "safe_name", "root": root_str, "name": "../escape"}));
    assert!(bad.is_err());
    let data = dispatch(
        &json!({"kind": "read_input", "root": root_str, "rel": "narwhal3d/icons/narwhal-box.png"}),
    )
    .unwrap();
    assert!(data["ok"] == true);
    assert!(data["$bytes"].is_string());
    let inv = dispatch(&json!({"kind": "asset_inventory", "root": root_str})).unwrap();
    assert!(inv["ok"] == true);
    assert!(inv["assets"].is_object());
    assert!(
        inv["assets"]["narwhal3d/icons/narwhal-box.png"].is_object()
            || inv["assets"]["narwhal3d/icons/generated-add-clipping-plane.png"].is_object()
    );
    let dest = dispatch(
        &json!({"kind": "asset_destination", "root": root_str, "rel": "artwork/icons/3dface.png"}),
    )
    .unwrap();
    assert_eq!(dest["destination"], "assets/artwork/icons/3dface.png");
}

#[test]
fn safe_names_dispatch_batch_is_atomic_and_bounded() {
    let root_str = root().to_string_lossy().to_string();
    // A bulk input containing one unsafe name refuses the whole batch with the
    // scalar refusal text naming the first offending spelling; no partial
    // success is ever returned.
    let bad = dispatch(&json!({"kind": "safe_names", "root": root_str,
                               "names": ["a.png", "More_Data\u{2f}private.png", "../escape"]}));
    let err = bad.unwrap_err();
    assert!(err.contains("More_Data\u{2f}private.png"), "{err}");
    // Well-formed bulk input echoes every admitted name in input order.
    let good = dispatch(&json!({"kind": "safe_names", "root": root_str,
                                "names": ["a.png", "b/c.svg"]}))
    .unwrap();
    assert!(good["ok"] == true);
    assert_eq!(good["names"], json!(["a.png", "b/c.svg"]));
    // Malformed batches fail closed.
    for request in [
        json!({"kind": "safe_names", "root": root_str}),
        json!({"kind": "safe_names", "root": root_str, "names": "a.png"}),
        json!({"kind": "safe_names", "root": root_str, "names": ["a.png", 5]}),
    ] {
        assert!(
            dispatch(&request).is_err(),
            "malformed batch must be refused: {request}"
        );
    }
}
