//! The Linux container builder (`linux-native-build`): component set, source
//! inventories, container argv and source-bound staging. Ported from the retired
//! scripts/test_release_{ui_core,application_core}.py builder checks.
use narwhal_source_tools::linux_native_build::{self as b, Args};
use narwhal_source_tools::linux_release::NATIVE_COMPONENTS;
use narwhal_source_tools::ui_gate::ui_core_required_source;
use narwhal_source_tools::windows_release::{ui_core_source_receipt, verify_ui_core_source};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("nw-lnb-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn put(path: &Path, data: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

#[test]
fn every_packaged_component_is_built_and_nothing_else() {
    let built: BTreeSet<&str> = b::COMPONENTS
        .iter()
        .flat_map(|(_, a)| a.iter().copied())
        .collect();
    assert_eq!(built, NATIVE_COMPONENTS.into_iter().collect());
    assert_eq!(
        b::components("application_core"),
        Some(&["libnarwhal_application_core.so"][..])
    );
    assert_eq!(
        b::components("ui_core"),
        Some(&["libnarwhal_ui_core.so"][..])
    );
}

#[test]
fn application_core_inventory_binds_its_path_crates_and_licenses() {
    let r = root();
    let inputs = b::inventory(&r, "application_core").unwrap();
    for name in [
        "Cargo.toml",
        "Cargo.lock",
        "OPENNURBS_LICENSE",
        "generate_ordinal.rs",
        "src/ordinal_map.rs",
    ] {
        let rel = format!("native/application_core/{name}");
        assert_eq!(inputs[&rel], b::digest(&r.join(&rel)).unwrap(), "{rel}");
    }
    assert!(!inputs.keys().any(|k| k.contains("/target/")));
    assert!(inputs.contains_key("native/command_core/src/engine.rs"));
    assert!(inputs.contains_key("native/pure_core/src/coords_owned.rs"));
    assert!(inputs.keys().any(|k| k.starts_with("native/app_paths/")));
    let notices = fs::read_to_string(r.join("licenses/Native-Rust-Dependencies.txt")).unwrap();
    let lock: toml::Table = fs::read_to_string(r.join("native/application_core/Cargo.lock"))
        .unwrap()
        .parse()
        .unwrap();
    for p in lock["package"].as_array().unwrap() {
        if p.get("source").is_some() {
            let line = format!(
                "{} {} —",
                p["name"].as_str().unwrap(),
                p["version"].as_str().unwrap()
            );
            assert!(notices.contains(&line), "{line}");
        }
    }
    let table = fs::read_to_string(r.join("native/application_core/src/ordinal_map.rs")).unwrap();
    assert_eq!(
        table.lines().filter(|l| l.starts_with("    (0x")).count(),
        205
    );
}

#[test]
fn ui_core_inventory_tracks_every_byte_and_refuses_symlinks() {
    let r = root();
    let inputs = b::inventory(&r, "ui_core").unwrap();
    for name in ui_core_required_source() {
        assert!(
            inputs.contains_key(&format!("native/ui_core/{name}")),
            "{name}"
        );
    }
    assert!(!inputs
        .keys()
        .any(|k| k.contains("/target/") || k.contains("__pycache__")));
    let t = Tmp::new("inv");
    for name in inputs.keys() {
        put(&t.0.join(name), &fs::read(r.join(name)).unwrap());
    }
    assert_eq!(b::inventory(&t.0, "ui_core").unwrap(), inputs);
    put(&t.0.join("native/ui_core/src/popup.rs"), b"changed");
    assert_ne!(b::inventory(&t.0, "ui_core").unwrap(), inputs);
    std::os::unix::fs::symlink(
        t.0.join("native/ui_core/LICENSE"),
        t.0.join("native/ui_core/l"),
    )
    .unwrap();
    assert!(b::inventory(&t.0, "ui_core")
        .unwrap_err()
        .contains("unreviewed source symlink"));
    assert!(
        b::inventory(&t.0, "welcome").is_err(),
        "missing welcome inputs must refuse"
    );
}

#[test]
fn ui_core_staging_writes_a_receipt_the_release_verifier_accepts() {
    let r = root();
    let t = Tmp::new("stage");
    let (target, out) = (t.0.join("target"), t.0.join("out"));
    put(&target.join("release/libnarwhal_ui_core.so"), b"fixture");
    let before = b::inventory(&r, "ui_core").unwrap();
    b::stage("ui_core", &target, &out, &before, None).unwrap();
    let bin = out.join("bin");
    assert!(bin.join(ui_core_source_receipt()).is_file());
    let verified = verify_ui_core_source(&bin, &r, "libnarwhal_ui_core.so").unwrap();
    assert_eq!(verified["inputs"], serde_json::json!(before));
    // Same bytes restage; different bytes never overwrite a staged artifact.
    b::stage("ui_core", &target, &out, &before, None).unwrap();
    put(&target.join("release/libnarwhal_ui_core.so"), b"other");
    assert!(b::stage("ui_core", &target, &out, &before, None)
        .unwrap_err()
        .contains("refusing to overwrite"));
    // Geometry staging cannot publish a receipt without its executed probe.
    put(&target.join("release/libnarwhal_geometry_core.so"), b"g");
    assert!(b::stage("geometry_core", &target, &out, &before, None).is_err());
}

#[test]
fn container_is_offline_read_only_and_bounded() {
    let args: Vec<String> = [
        "--crate",
        "ui_core",
        "--source-root",
        "/s",
        "--output",
        "/o",
        "--seed-target",
        "/t",
        "--occt-source",
        "/os",
        "--occt-libs",
        "/ol",
        "--jobs",
        "3",
    ]
    .map(String::from)
    .to_vec();
    let a: Args = b::parse_args(&args).unwrap();
    let c = b::container_command(
        &a,
        Path::new("/s"),
        Path::new("/o/t"),
        Path::new("/h"),
        Path::new("/os"),
        Path::new("/ol"),
    );
    for flag in [
        "--network=none",
        "--read-only",
        "--pull=never",
        "--cpus=3",
        "/s:/proj:ro",
        "/o/t:/target:rw",
        "CARGO_NET_OFFLINE=true",
        b::IMAGE,
        "/proj/native/ui_core",
    ] {
        assert!(c.iter().any(|x| x == flag), "{flag}");
    }
    assert_eq!(
        &c[c.len() - 7..],
        [
            "cargo",
            "build",
            "--release",
            "--frozen",
            "--offline",
            "--jobs",
            "3"
        ]
    );
    let mut bad = args.clone();
    bad[13] = "5".into();
    assert!(b::parse_args(&bad).is_err());
    bad[13] = "2".into();
    bad[1] = "blender".into();
    assert!(b::parse_args(&bad).is_err());
    assert!(b::parse_args(&args[..4]).is_err());
}

#[test]
fn pure_core_probe_list_covers_every_probe_identity() {
    let names: BTreeSet<&str> = b::PURE_CORE_PROBES.iter().map(|(_, n)| *n).collect();
    assert_eq!(names.len(), b::PURE_CORE_PROBES.len());
    assert!(
        names.contains("PURE_CORE_PARSE_PROBE") && names.contains("PURE_CORE_RETIREMENT_PROBE")
    );
}
