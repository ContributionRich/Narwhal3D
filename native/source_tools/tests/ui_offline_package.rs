//! Focused Rust contracts for the UI offline package port. These mirror the
//! stage/ZIP mutants of `spike/test_ui_bundle.py` (source omission resealed,
//! referenced-icon omission without a manifest hint, content tamper, ZIP
//! omission/traversal/duplicate/forbidden members, document-relative DOM URLs
//! versus stylesheet-relative CSS URLs, and network/missing-resource refusal)
//! against the production Rust caller in `ui_offline_package`.
use narwhal_source_tools::sha;
use narwhal_source_tools::ui_offline_package::{
    icon_names, make_zip, safe_name, validate_stage, validate_zip, MAX_FILE, NAME,
};
use serde_json::{json, Map, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

struct Fixture {
    root: PathBuf,
    stage: PathBuf,
    inputs: Value,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn collect_files(stage: &Path, dir: &Path, out: &mut BTreeMap<String, PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() && !path.is_symlink() {
            collect_files(stage, &path, out);
        } else if path.is_file() {
            let rel = path
                .strip_prefix(stage)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(rel, path);
        }
    }
}

fn reseal(stage: &Path, inputs: &Value) {
    let mut files = BTreeMap::new();
    collect_files(stage, stage, &mut files);
    let mut records = Map::new();
    for (rel, path) in files {
        if rel == "MANIFEST.json" {
            continue;
        }
        let data = fs::read(&path).unwrap();
        records.insert(rel, json!({"sha256": sha(&data), "bytes": data.len()}));
    }
    let manifest = json!({"inputs": inputs, "files": records});
    fs::write(
        stage.join("MANIFEST.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

fn input_record(bundle_path: &str, data: &[u8]) -> Value {
    json!({"bundle_path": bundle_path, "sha256": sha(data), "bytes": data.len()})
}

const SOURCE_BYTES: &[u8] = b"# fixture ai settings popup\n";
const ICON_BYTES: &[u8] = b"\x89PNG\r\nfixture icon bytes";

fn fixture() -> Fixture {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root =
        std::env::temp_dir().join(format!("narwhal-ui-offline-{}-{nonce}", std::process::id()));
    let stage = root.join("stage");
    let files: BTreeMap<&str, &[u8]> = [
        (
            "index.html",
            b"<link href=\"playground/style.css\"><script src=\"playground/app.js\"></script>"
                as &[u8],
        ),
        ("playground/app.js", b"\"use strict\";"),
        ("playground/style.css", b"body { color: black; }"),
        ("source/narwhal3d/ai_settings_popup.py", SOURCE_BYTES),
        ("assets/icons/v4-panel-ai-assistant.png", ICON_BYTES),
        (
            "data/ui_data.json",
            br#"{"inspector_tabs": [{"icon": "v4-panel-ai-assistant.png"}]}"#,
        ),
        (
            "data/coverage.json",
            br#"{"surfaces": {"AI settings": ["source/narwhal3d/ai_settings_popup.py"]}}"#,
        ),
    ]
    .into_iter()
    .collect();
    for (rel, data) in &files {
        let target = stage.join(rel);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, data).unwrap();
    }
    let inputs = json!({
        "narwhal3d/ai_settings_popup.py": input_record(
            "source/narwhal3d/ai_settings_popup.py", SOURCE_BYTES),
        "narwhal3d/icons/v4-panel-ai-assistant.png": input_record(
            "assets/icons/v4-panel-ai-assistant.png", ICON_BYTES),
    });
    reseal(&stage, &inputs);
    Fixture {
        root,
        stage,
        inputs,
    }
}

fn validate(fx: &Fixture) -> Result<usize, String> {
    validate_stage(&fx.stage, &fx.inputs)
}

fn validate_with(fx: &Fixture, inputs: &Value) -> Result<usize, String> {
    validate_stage(&fx.stage, inputs)
}

#[test]
fn icon_names_recurses_dicts_and_lists_skipping_empty() {
    let value = json!({
        "icon": "a.png",
        "nested": [{"icon": "b.png"}, {"icon": ""}, {"label": "c.png"}],
        "deep": {"x": {"icon": "a.png"}},
    });
    assert_eq!(
        icon_names(&value),
        ["a.png".to_string(), "b.png".to_string()]
            .into_iter()
            .collect()
    );
    assert!(icon_names(&json!(["no icons here"])).is_empty());
}

#[test]
fn safe_name_rejects_python_mutants_and_accepts_bundle_paths() {
    for name in [
        "../escape",
        "/absolute",
        "a/../../escape",
        "a\\b",
        "C:/escape",
        "a//b",
        "More_Data/private.png",
        "source/vendor/font.woff2",
        "bug_reports/BUG_REPORTS.md",
        "assets/model.3dm",
        "source/mod.pyc",
        "assets/.env",
    ] {
        assert!(safe_name(name).is_err(), "{name}");
    }
    for name in [
        "index.html",
        "playground/app.js",
        "playground/style.css",
        "assets/icons/v4-panel-ai-assistant.png",
        "data/ui_data.json",
        "source/narwhal3d/ui.py",
    ] {
        assert!(safe_name(name).is_ok(), "{name}");
    }
}

#[test]
fn stage_fixture_validates_green() {
    let fx = fixture();
    assert_eq!(validate(&fx).unwrap(), 7);
}

#[test]
fn mutation_source_omission_detected_even_if_manifest_resealed() {
    let fx = fixture();
    validate(&fx).unwrap();
    let path = fx.stage.join("source/narwhal3d/ai_settings_popup.py");
    let original = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    reseal(&fx.stage, &fx.inputs);
    let error = validate(&fx).unwrap_err();
    assert!(error.contains("required source/asset omitted"), "{error}");
    fs::write(&path, &original).unwrap();
    reseal(&fx.stage, &fx.inputs);
    validate(&fx).unwrap();
}

#[test]
fn mutation_referenced_icon_omission_detected_without_manifest_hint() {
    let fx = fixture();
    let path = fx.stage.join("assets/icons/v4-panel-ai-assistant.png");
    let original = fs::read(&path).unwrap();
    let mut inputs = fx.inputs.clone();
    inputs
        .as_object_mut()
        .unwrap()
        .remove("narwhal3d/icons/v4-panel-ai-assistant.png");
    fs::remove_file(&path).unwrap();
    reseal(&fx.stage, &inputs);
    let error = validate_with(&fx, &inputs).unwrap_err();
    assert!(error.contains("required UI icon missing"), "{error}");
    fs::write(&path, &original).unwrap();
    reseal(&fx.stage, &fx.inputs);
    validate(&fx).unwrap();
}

#[test]
fn mutation_content_tamper_detected_then_restored() {
    let fx = fixture();
    let path = fx.stage.join("source/narwhal3d/ai_settings_popup.py");
    let original = fs::read(&path).unwrap();
    fs::write(&path, b"# accidental truncation\n").unwrap();
    let error = validate(&fx).unwrap_err();
    assert!(error.contains("hash/size mismatch"), "{error}");
    fs::write(&path, &original).unwrap();
    validate(&fx).unwrap();
}

#[test]
fn manifest_coverage_and_input_mismatch_refused() {
    let fx = fixture();
    fs::write(fx.stage.join("extra.txt"), b"unsealed").unwrap();
    let error = validate(&fx).unwrap_err();
    assert!(error.contains("manifest coverage mismatch"), "{error}");
    fs::remove_file(fx.stage.join("extra.txt")).unwrap();
    reseal(&fx.stage, &json!({}));
    let error = validate(&fx).unwrap_err();
    assert!(
        error.contains("source/asset input coverage mismatch"),
        "{error}"
    );
}

#[test]
fn oversized_file_refused_at_hash_size_step() {
    let fx = fixture();
    fs::write(
        fx.stage.join("big.bin"),
        vec![b'x'; (MAX_FILE + 1) as usize],
    )
    .unwrap();
    reseal(&fx.stage, &fx.inputs);
    let error = validate(&fx).unwrap_err();
    assert!(error.contains("hash/size mismatch"), "{error}");
}

#[test]
fn dom_image_urls_are_document_relative_not_script_relative() {
    let fx = fixture();
    let js = fx.stage.join("playground/app.js");
    fs::write(
        &js,
        "const image={}; image.src='assets/icons/v4-panel-ai-assistant.png';",
    )
    .unwrap();
    reseal(&fx.stage, &fx.inputs);
    validate(&fx).unwrap();
    fs::write(&js, "const image={}; image.src='assets/icons/absent.png';").unwrap();
    reseal(&fx.stage, &fx.inputs);
    let error = validate(&fx).unwrap_err();
    assert!(
        error.contains("missing/offline-unsafe browser resource: assets/icons/absent.png"),
        "{error}"
    );
}

/// Required producer mutation: resolving JS-assigned DOM URLs against the
/// script directory (`playground/`) instead of the document at `index.html`
/// (`.`) turns the document-relative fixture above RED, because the icon only
/// exists at the document-relative target. This test pins both membership
/// facts and the GREEN production validation that the mutation would break.
#[test]
fn producer_mutation_script_relative_would_fail_document_relative_fixture() {
    let fx = fixture();
    let js = fx.stage.join("playground/app.js");
    fs::write(&js, "image.src='assets/icons/v4-panel-ai-assistant.png';").unwrap();
    reseal(&fx.stage, &fx.inputs);
    let manifest: Value =
        serde_json::from_slice(&fs::read(fx.stage.join("MANIFEST.json")).unwrap()).unwrap();
    let entries = manifest["files"].as_object().unwrap();
    assert!(entries.contains_key("assets/icons/v4-panel-ai-assistant.png"));
    assert!(!entries.contains_key("playground/assets/icons/v4-panel-ai-assistant.png"));
    validate(&fx).unwrap();
}

#[test]
fn offline_network_and_missing_css_refused_then_restored() {
    let fx = fixture();
    let js = fx.stage.join("playground/app.js");
    let original_js = fs::read(&js).unwrap();
    fs::write(&js, "fetch(\"https://example.invalid\");").unwrap();
    reseal(&fx.stage, &fx.inputs);
    let error = validate(&fx).unwrap_err();
    assert!(error.contains("network API in playground"), "{error}");
    fs::write(&js, &original_js).unwrap();

    let css = fx.stage.join("playground/style.css");
    fs::write(&css, "body { background: url(missing.png); }").unwrap();
    reseal(&fx.stage, &fx.inputs);
    let error = validate(&fx).unwrap_err();
    assert!(
        error.contains("missing/offline-unsafe browser resource: playground/missing.png"),
        "{error}"
    );
    fs::write(&css, "body { color: black; }").unwrap();
    reseal(&fx.stage, &fx.inputs);
    validate(&fx).unwrap();
}

#[test]
fn css_urls_are_stylesheet_relative() {
    let fx = fixture();
    fs::write(
        fx.stage.join("playground/assets-relative.png"),
        b"css relative",
    )
    .unwrap();
    fs::write(
        fx.stage.join("playground/style.css"),
        "body { background: url(assets-relative.png); }",
    )
    .unwrap();
    reseal(&fx.stage, &fx.inputs);
    // Document-relative resolution would look for a root-level
    // "assets-relative.png" entry, which does not exist.
    let manifest: Value =
        serde_json::from_slice(&fs::read(fx.stage.join("MANIFEST.json")).unwrap()).unwrap();
    assert!(!manifest["files"]
        .as_object()
        .unwrap()
        .contains_key("assets-relative.png"));
    validate(&fx).unwrap();
}

#[test]
fn fragment_and_data_references_allowed() {
    let fx = fixture();
    fs::write(
        fx.stage.join("index.html"),
        "<a href=\"#section\">top</a><script src=\"playground/app.js\"></script>",
    )
    .unwrap();
    fs::write(
        fx.stage.join("playground/app.js"),
        "image.src='data:image/png;base64,iVBORw0KGgo=';",
    )
    .unwrap();
    reseal(&fx.stage, &fx.inputs);
    validate(&fx).unwrap();
}

#[cfg(unix)]
#[test]
fn symlink_in_stage_refused() {
    let fx = fixture();
    std::os::unix::fs::symlink(fx.stage.join("index.html"), fx.stage.join("linked.html")).unwrap();
    let error = validate(&fx).unwrap_err();
    assert!(error.contains("symlink in stage"), "{error}");
}

fn craft_zip(zip_path: &Path, stage: &Path, mode: &str) {
    let script = r#"
import sys, warnings, zipfile
from pathlib import Path
stage = Path(sys.argv[1]); out = sys.argv[2]; mode = sys.argv[3]
files = [p for p in sorted(stage.rglob("*")) if p.is_file()]
name = "Narwhal3D-UI-Designer"
entries = [(name + "/" + p.relative_to(stage).as_posix(), p.read_bytes()) for p in files]
compression = zipfile.ZIP_STORED if mode == "stored" else zipfile.ZIP_DEFLATED
if mode == "omit":
    entries = entries[:-1]
elif mode == "traversal":
    entries = entries + [("../escape", b"bad")]
elif mode == "duplicate":
    entries = entries + [entries[0]]
elif mode == "forbidden":
    entries = entries + [(name + "/More_Data/private.png", b"bad")]
elif mode == "content":
    entries[0] = (entries[0][0], b"tampered content")
with warnings.catch_warnings():
    warnings.simplefilter("ignore", UserWarning)
    with zipfile.ZipFile(out, "w", compression) as archive:
        if mode == "symlink":
            info = zipfile.ZipInfo(entries[0][0], date_time=(1980, 1, 1, 0, 0, 0))
            info.create_system = 3
            info.external_attr = 0o120777 << 16
            archive.writestr(info, b"/etc/passwd")
            entries = entries[1:]
        for arcname, data in entries:
            archive.writestr(arcname, data)
"#;
    let output = Command::new("python3")
        .arg("-c")
        .arg(script)
        .arg(stage)
        .arg(zip_path)
        .arg(mode)
        .output()
        .expect("python3 is required to craft ZIP mutants");
    assert!(
        output.status.success(),
        "craft_zip {mode} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn zip_roundtrip_validates() {
    let fx = fixture();
    let zip_path = fx.root.join("bundle.zip");
    let members = make_zip(&zip_path, &fx.stage).unwrap();
    assert_eq!(members, 8);
    assert_eq!(validate_zip(&zip_path, &fx.stage).unwrap(), 8);
}

#[test]
fn zip_omission_traversal_duplicate_and_forbidden_refused() {
    let fx = fixture();
    let zip_path = fx.root.join("bundle.zip");
    make_zip(&zip_path, &fx.stage).unwrap();
    for mode in ["omit", "traversal", "duplicate", "forbidden"] {
        craft_zip(&zip_path, &fx.stage, mode);
        let result = validate_zip(&zip_path, &fx.stage);
        assert!(result.is_err(), "{mode} unexpectedly accepted: {result:?}");
    }
    make_zip(&zip_path, &fx.stage).unwrap();
}

#[test]
fn zip_content_crc_and_symlink_mutants_refused() {
    let fx = fixture();
    let zip_path = fx.root.join("bundle.zip");

    craft_zip(&zip_path, &fx.stage, "content");
    let error = validate_zip(&zip_path, &fx.stage).unwrap_err();
    assert!(error.contains("ZIP content mismatch"), "{error}");

    craft_zip(&zip_path, &fx.stage, "stored");
    let mut bytes = fs::read(&zip_path).unwrap();
    let needle = b"fixture ai settings";
    let at = bytes
        .windows(needle.len())
        .position(|window| window == needle)
        .expect("stored fixture payload must be locatable");
    bytes[at] ^= 0xff;
    fs::write(&zip_path, &bytes).unwrap();
    let error = validate_zip(&zip_path, &fx.stage).unwrap_err();
    assert!(
        error.contains("CRC") || error.contains("content mismatch"),
        "{error}"
    );

    craft_zip(&zip_path, &fx.stage, "symlink");
    let error = validate_zip(&zip_path, &fx.stage).unwrap_err();
    assert!(error.contains("ZIP symlink refused"), "{error:?}");

    let _ = NAME;
}

#[test]
fn dispatch_rpc_validate_stage_and_icon_names() {
    let fx = fixture();
    let reply = narwhal_source_tools::dispatch(&json!({
        "op": "ui_offline_package",
        "action": "validate_stage",
        "stage": fx.stage.to_string_lossy(),
        "expected_inputs": fx.inputs,
    }))
    .unwrap();
    assert_eq!(reply["files"], 7);

    let icons = narwhal_source_tools::dispatch(&json!({
        "op": "ui_offline_package",
        "action": "icon_names",
        "value": {"tabs": [{"icon": "v4-panel-ai-assistant.png"}]},
    }))
    .unwrap();
    assert_eq!(icons["icons"], json!(["v4-panel-ai-assistant.png"]));

    let path = fx.stage.join("source/narwhal3d/ai_settings_popup.py");
    fs::write(&path, b"tampered").unwrap();
    let error = narwhal_source_tools::dispatch(&json!({
        "op": "ui_offline_package",
        "action": "validate_stage",
        "stage": fx.stage.to_string_lossy(),
        "expected_inputs": fx.inputs,
    }))
    .unwrap_err();
    assert!(error.contains("hash/size mismatch"), "{error}");
}
