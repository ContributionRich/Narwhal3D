//! Startup-source and joint-removal admission contracts, transferred from
//! `spike/test_native_admission_owned.py` and `spike/test_pure_core_packaging.py`.
//! Library admission, public closure and frozen captures are in
//! `pure_packaging_closure.rs`.
use narwhal_source_tools::{pure_abi as abi, pure_gate as gate, *};
use std::{path::PathBuf, sync::OnceLock};

fn root() -> PathBuf {
    std::env::var_os("NARWHAL_SOURCE_TEST_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(gate::project_root)
}

fn lib_filename() -> &'static str {
    if cfg!(target_os = "windows") {
        "narwhal_pure_core.dll"
    } else {
        "libnarwhal_pure_core.so"
    }
}

fn library() -> PathBuf {
    static LIB: OnceLock<PathBuf> = OnceLock::new();
    LIB.get_or_init(|| {
        if let Some(p) = std::env::var_os("NARWHAL_PURE_CORE") {
            return PathBuf::from(p);
        }
        if let Some(target_dir) = std::env::var_os("CARGO_TARGET_DIR") {
            let candidate = PathBuf::from(target_dir)
                .join("release")
                .join(lib_filename());
            if candidate.is_file() {
                return candidate;
            }
        }
        let target = std::env::temp_dir().join(format!(
            "source-tools-admission-build-{}",
            std::process::id()
        ));
        let args = vec![
            "cargo".into(),
            "build".into(),
            "--release".into(),
            "--locked".into(),
            "--offline".into(),
            "-j2".into(),
            "--manifest-path".into(),
            root()
                .join("native/pure_core/Cargo.toml")
                .display()
                .to_string(),
            "--target-dir".into(),
            target.display().to_string(),
        ];
        let (code, out, err) = gate::execute(&args, &root(), None, None, 300).unwrap();
        assert_eq!(code, 0, "{out}{err}");
        target.join("release").join(lib_filename())
    })
    .clone()
}

#[test]
fn matching_real_library_has_joint_removal_semantics() {
    let joint = abi::probe(&root(), &library(), "PURE_CORE_REMOVE_JOIN_PROBE").unwrap();
    assert_eq!(joint["retained_data"], true);
    assert_eq!(joint["refusals_no_write"], true);
}

#[test]
fn joint_source_closure_requires_remove_join_cv() {
    let meta = gate::metadata();
    let public = config();
    let name = "native/pure_core/src/remove_join_cv.rs";
    assert!(strings(&meta["RUST_REQUIRED_MODULE_FILES"])
        .iter()
        .any(|p| p == name));
    assert!(strings(&public["NATIVE_FILES"]).iter().any(|p| p == name));
    assert!(strings(&public["REQUIRED"]).iter().any(|p| p == name));
}
