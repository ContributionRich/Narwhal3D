//! Startup-source and joint-removal admission contracts, transferred from
//! `spike/test_native_admission_owned.py` and `spike/test_pure_core_packaging.py`.
//! Library admission, public closure and frozen captures are in
//! `pure_packaging_closure.rs`.
use narwhal_source_tools::{pure_abi as abi, pure_gate as gate, *};
use std::{fs, path::PathBuf, sync::OnceLock};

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

#[test]
fn startup_admission_source_guards_and_mutations() {
    let source = fs::read_to_string(root().join("launch/check_native.py")).unwrap();
    gate::verify_startup_admission_source(&source).unwrap();

    // Exact Join omission in check() must fail.
    let anchor = "    check_geometry_consumers()\n";
    assert_eq!(source.matches(anchor).count(), 1);
    assert!(
        gate::verify_startup_admission_source(&source.replacen(anchor, "    pass\n", 1)).is_err()
    );

    // Pure consumer omission or post-print ordering must fail.
    let pure_anchor = "    check_pure_consumers()\n";
    assert_eq!(source.matches(pure_anchor).count(), 1);
    assert!(
        gate::verify_startup_admission_source(&source.replacen(pure_anchor, "    pass\n", 1))
            .is_err()
    );
    let print_anchor =
        "    print('[narwhal3d] required native startup checks passed', flush=True)\n";
    assert_eq!(source.matches(print_anchor).count(), 1);
    for call_anchor in [pure_anchor, anchor] {
        let reordered = source.replacen(call_anchor, "", 1).replacen(
            print_anchor,
            &format!("{print_anchor}{call_anchor}"),
            1,
        );
        assert!(
            gate::verify_startup_admission_source(&reordered).is_err(),
            "post-print ordering survived: {call_anchor}"
        );
    }

    // Developer script imports, check_pure_core, test_join, and dxf_reader.read_dxf must fail.
    for forbidden in [
        "\nfrom scripts import check_pure_core\n",
        "\nfrom spike import helper\n",
        "\n# check_pure_core\n",
        "\ndxf_reader.read_dxf(b'')\n",
    ] {
        let mut mutated = source.clone();
        mutated.push_str(forbidden);
        assert!(
            gate::verify_startup_admission_source(&mutated).is_err(),
            "forbidden startup snippet survived: {forbidden:?}"
        );
    }

    // Removing any ROUND24 or nearest direct runtime consumer must fail.
    for call in [
        "native_tessellate.ear_clip",
        "native_tessellate.signed_area",
        "native_bspline.control_point_curve_polyline",
        "native_preview.rectangle",
        "native_preview.ring",
        "native_dxf_reader.decode_dxf",
        "native_nearest.PackedCurve",
        "native_nearest.search",
        "native_nearest.pack",
    ] {
        assert!(source.contains(call), "missing anchor {call}");
        let mutated = source.replace(call, &call.replacen('.', ".unused_", 1));
        assert!(
            gate::verify_startup_admission_source(&mutated).is_err(),
            "removed runtime consumer survived: {call}"
        );
    }

    // A consumer that survives only as text is not a call: renaming the real call
    // while the original spelling remains in a comment, a string, a docstring or
    // behind another receiver must still fail (the former AST `Call` contract).
    for call in [
        "native_tessellate.ear_clip",
        "native_bspline.control_point_curve_polyline",
        "native_preview.rectangle",
        "native_dxf_reader.decode_dxf",
        "native_nearest.search",
    ] {
        let renamed = source.replace(call, &call.replacen('.', ".unused_", 1));
        for decoy in [
            format!("\n# {call}(\n"),
            format!("\n_DECOY = '{call}('\n"),
            format!("\n_DECOY = \"\"\"\n{call}(\n\"\"\"\n"),
            format!("\n_DECOY = rb'{call}('\n"),
            format!("\nholder.{call}()\n"),
        ] {
            let mut mutated = renamed.clone();
            mutated.push_str(&decoy);
            assert!(
                gate::verify_startup_admission_source(&mutated).is_err(),
                "text-only consumer was admitted: {decoy:?}"
            );
        }
    }

    // Developer imports stay refused however the whitespace is written.
    for forbidden in [
        "\nfrom  scripts import x\n",
        "\nfrom\tspike.helper import y\n",
    ] {
        let mut mutated = source.clone();
        mutated.push_str(forbidden);
        assert!(
            gate::verify_startup_admission_source(&mutated).is_err(),
            "forbidden startup import survived: {forbidden:?}"
        );
    }

    // Formatting is not semantics: a real call written with extra spaces is
    // still the required consumer.
    let spaced = source.replacen(
        "native_preview.rectangle(",
        "native_preview . rectangle (",
        1,
    );
    gate::verify_startup_admission_source(&spaced).unwrap();

    // Removing any exact Join geometry symbol or reintroducing test_join must fail.
    for sym in [
        "join_exact_available",
        "join_breps",
        "from_recipe",
        "is_airtight",
        "face_types",
        "volume",
    ] {
        let mutated = source.replace(sym, "unused_geom_sym");
        assert!(
            gate::verify_startup_admission_source(&mutated).is_err(),
            "removed geometry symbol survived: {sym}"
        );
    }
    let with_test_join = source.replacen(
        "def check_geometry_consumers():\n",
        "def check_geometry_consumers():\n    test_join()\n",
        1,
    );
    assert!(gate::verify_startup_admission_source(&with_test_join).is_err());
}
