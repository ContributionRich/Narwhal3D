//! Pure-core packaging closure and real-ABI admission, transferred from
//! `spike/test_pure_core_packaging.py` (gate 32, B8). The Python suite keeps only
//! the cases that drive the Python release scripts (`assemble_*`, `verify_*`,
//! `build_*_native`) and the AST check of `spike/test_import.py`.
//!
//! Every Python "check goes RED when the manifest is trimmed" case is kept as a
//! Rust mutation over the same policy values: the check functions below take the
//! policy as data, so each mutant is the policy minus one required entry.
use narwhal_source_tools::{self as tools, pure_gate as gate};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

const PREFIX: &str = "narwhal_pure_core_";
const ROUND23_ADDED: [&str; 13] = [
    "vector_encode_v1",
    "vector_len_v1",
    "vector_copy_v1",
    "vector_free_v1",
    "vector_validate_v1",
    "dxf_owned_abi_version",
    "dxf_owned_colors",
    "dxf_owned_units",
    "dxf_owned_capacity",
    "dxf_owned_encode",
    "tween_plan_v1",
    "tween_knots_v1",
    "tween_lengths_v1",
];
const ROUND24_ADDED: [&str; 6] = [
    "ear_clip_display",
    "earclip_signed_area_v1",
    "control_point_curve_preview",
    "preview_sample_v1",
    "dxf_reader24_abi_version",
    "dxf_reader24_decode",
];
/// Round-24 exports that already existed before round 24 (kept, not introduced).
const ROUND24_PREEXISTING: [&str; 2] = ["ear_clip_display", "control_point_curve_preview"];
const ROUND20_HOSTS: [&str; 12] = [
    "spike/test_native_nearest.py",
    "spike/test_native_display_samples.py",
    "spike/test_native_curve_samples.py",
    "spike/test_native_arclength.py",
    "spike/test_coil_owned.py",
    "spike/test_interpolate.py",
    "spike/test_stl_import_boundary.py",
    "spike/test_catenary.py",
    "spike/test_catenary_owned.py",
    "spike/test_native_obj.py",
    "spike/test_dxf_writer_owned.py",
    "spike/test_native_admission_owned.py",
];
const ROUND23_HOSTS: [&str; 2] = [
    "spike/test_dxf_writer_owned.py",
    "spike/test_native_admission_owned.py",
];
const ROUND24_HOSTS: [&str; 2] = [
    "spike/test_preview24_boundaries.py",
    "spike/test_dxf_reader24_boundaries.py",
];
const ROUND24_MODULE: &str = "native/pure_core/src/preview_primitives.rs";
const DXF_LEGACY_FILES: [&str; 7] = [
    "native/pure_core/tests/dxf_legacy_abi.rs",
    "native/pure_core/tests/dxf_legacy_abi.h",
    "native/pure_core/tests/fixtures/dxf_legacy_abi/README.md",
    "native/pure_core/tests/fixtures/dxf_legacy_abi/analytic.dxf",
    "native/pure_core/tests/fixtures/dxf_legacy_abi/analytic.packed",
    "native/pure_core/tests/fixtures/dxf_legacy_abi/empty.packed",
    "native/pure_core/tests/fixtures/dxf_legacy_abi/specification.json",
];

fn root() -> PathBuf {
    std::env::var_os("NARWHAL_SOURCE_TEST_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(gate::project_root)
}
fn crate_dir() -> PathBuf {
    root().join("native/pure_core")
}
fn exported(name: &str) -> String {
    format!("{PREFIX}{name}")
}
fn set(v: &Value) -> BTreeSet<String> {
    tools::strings(v).into_iter().collect()
}
/// The policy every check reads: publication config merged with pure-gate metadata.
fn policy() -> Value {
    tools::config()
}
fn closure(policy: &Value) -> Result<BTreeSet<String>, String> {
    gate::closure(&root(), &crate_dir(), policy, policy).map(|v| v.into_iter().collect())
}
fn require(ok: bool, what: impl Into<String>) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(what.into())
    }
}
fn recursive(policy: &Value, dir: &str) -> BTreeSet<String> {
    tools::recursive_files(&root(), dir, policy)
        .unwrap()
        .into_iter()
        .collect()
}
fn without(policy: &Value, key: &str, drop: &str) -> Value {
    let mut p = policy.clone();
    let kept: Vec<Value> = tools::strings(&policy[key])
        .into_iter()
        .filter(|s| s != drop)
        .map(Value::from)
        .collect();
    p[key] = Value::Array(kept);
    p
}
/// Every listed mutant must make `check` fail, and the unmutated policy must pass.
fn load_bearing(check: fn(&Value) -> Result<(), String>, mutants: Vec<(String, Value)>) {
    let base = policy();
    check(&base).expect("unmutated policy passes");
    assert!(!mutants.is_empty());
    for (label, mutant) in mutants {
        assert!(check(&mutant).is_err(), "mutant survived: {label}");
    }
}

// -- closure checks (formerly PackageTests / Round23/24 / DxfLegacy closure tests) --

fn round20_closure(p: &Value) -> Result<(), String> {
    let closure = closure(p)?;
    require(
        closure == set(&p["RUST_INTEGRATION_FILES"]),
        "closure differs from RUST_INTEGRATION_FILES",
    )?;
    let suites = tools::strings(&p["RUST_INTEGRATION_SUITES"]);
    let unique: BTreeSet<_> = suites.iter().cloned().collect();
    require(suites.len() == unique.len(), "duplicate integration suite")?;
    let on_disk: BTreeSet<String> = fs::read_dir(crate_dir().join("tests"))
        .unwrap()
        .filter_map(|e| {
            let path = e.unwrap().path();
            (path.extension().is_some_and(|x| x == "rs"))
                .then(|| path.file_stem().unwrap().to_string_lossy().into_owned())
        })
        .collect();
    require(unique == on_disk, "suites are not one per tests/*.rs")?;
    for suite in [
        "coords_message_golden",
        "legacy_v1_cases",
        "interpolate32_properties",
        "curve_construction_host_cases",
        "options29_engine",
        "options29_ffi",
        "options29_prompt",
        "options29_prompt_ffi",
        "options29_registration",
        "options_coerce_prompt",
        "preview_compute_truncatedcone",
        "preview_compute_tube",
    ] {
        require(unique.contains(suite), format!("missing suite {suite}"))?;
    }
    let public: BTreeSet<_> = set(&p["NATIVE_FILES"])
        .union(&set(&p["TEST_FILES"]))
        .cloned()
        .collect();
    let pytests = set(&p["PURE_CORE_PYTESTS"]);
    for host in ROUND20_HOSTS {
        require(
            pytests.contains(host),
            format!("host {host} not in PURE_CORE_PYTESTS"),
        )?;
        require(public.contains(host), format!("host {host} not public"))?;
        require(root().join(host).is_file(), format!("host {host} missing"))?;
    }
    Ok(())
}

#[test]
fn round20_public_closure_retains_host_suites() {
    load_bearing(
        round20_closure,
        ROUND20_HOSTS
            .iter()
            .map(|h| (h.to_string(), without(&policy(), "PURE_CORE_PYTESTS", h)))
            .collect(),
    );
}

fn round22_routes(p: &Value) -> Result<(), String> {
    require(
        root().join("narwhal3d/native_obj.py").is_file(),
        "native_obj.py missing",
    )?;
    require(
        recursive(p, "narwhal3d").contains("narwhal3d/native_obj.py"),
        "native_obj.py not public",
    )?;
    let pytests = set(&p["PURE_CORE_PYTESTS"]);
    for host in [
        "spike/test_catenary.py",
        "spike/test_catenary_owned.py",
        "spike/test_native_obj.py",
    ] {
        require(pytests.contains(host), format!("host {host}"))?;
    }
    require(
        p["PURE_CORE_RETIREMENT_IDENTITY"]["retirement_abi"] == 26,
        "retirement ABI",
    )?;
    let exports = set(&p["PURE_CORE_RETIREMENT_EXPORTS"]);
    for name in ["catenary_plan_v2", "obj_encode_into"] {
        require(exports.contains(&exported(name)), format!("export {name}"))?;
    }
    Ok(())
}

#[test]
fn round22_required_obj_adapter_and_host_routes_are_public() {
    let base = policy();
    let mut mutants: Vec<(String, Value)> = ["catenary_plan_v2", "obj_encode_into"]
        .iter()
        .map(|e| {
            (
                e.to_string(),
                without(&base, "PURE_CORE_RETIREMENT_EXPORTS", &exported(e)),
            )
        })
        .collect();
    let mut stale = base.clone();
    stale["PURE_CORE_RETIREMENT_IDENTITY"]["retirement_abi"] = json!(22);
    mutants.push(("retirement ABI 22".into(), stale));
    mutants.push((
        "catenary host".into(),
        without(&base, "PURE_CORE_PYTESTS", "spike/test_catenary_owned.py"),
    ));
    load_bearing(round22_routes, mutants);
}

const STL_CAPTURE: &str = "native/pure_core/tests/fixtures/stl_prefix_headers.bin";
fn stl_capture(p: &Value, data: Vec<u8>) -> Result<(), String> {
    require(data.len() == 40960, "capture size")?;
    require(
        tools::sha(&data) == "c8ca18b3fb9048eb7a6a116e7aafdb7d36361ceded90aa2abd58de851df00b8a",
        "capture hash",
    )?;
    let entries = BTreeMap::from([(STL_CAPTURE.to_string(), ("100644".to_string(), data))]);
    let problems = tools::audit_entries(&root(), &entries, false, p);
    require(
        problems.is_empty(),
        format!("audit exception needed: {problems:?}"),
    )?;
    require(
        set(&p["RUST_INTEGRATION_FILES"]).contains(STL_CAPTURE),
        "capture outside the closure",
    )
}

#[test]
fn independent_binary_stl_capture_needs_no_public_audit_exception() {
    let p = policy();
    let data = fs::read(root().join(STL_CAPTURE)).unwrap();
    stl_capture(&p, data.clone()).unwrap();
    let mut damaged = data.clone();
    damaged[0] ^= 1;
    assert!(
        stl_capture(&p, damaged).is_err(),
        "damaged capture admitted"
    );
    let trimmed = without(&p, "RUST_INTEGRATION_FILES", STL_CAPTURE);
    assert!(
        stl_capture(&trimmed, data).is_err(),
        "closure omission admitted"
    );
}

fn round23_native_files() -> BTreeSet<String> {
    // The round-23 closure as recorded by the original suite: sources, headers and
    // every frozen capture. FROZEN_DXF23_FILES must equal the dxf_writer23 subset.
    let mut files: BTreeSet<String> = [
        "tests/dxf_owned.h",
        "tests/dxf_owned.rs",
        "tests/encoder_legacy_abi.rs",
        "tests/fixtures/dxf_legacy23.txt",
        "tests/fixtures/encoder_legacy23_provenance.txt",
        "tests/fixtures/tween_host23.json",
        "tests/fixtures/tween_lengths23.txt",
        "tests/fixtures/tween_original23.txt",
        "tests/fixtures/tween_provenance23.txt",
        "tests/fixtures/vector23_golden.txt",
        "tests/fixtures/vector23_provenance.txt",
        "tests/fixtures/vector23_titles.txt",
        "tests/fixtures/vector_legacy23.txt",
        "tests/obj_legacy_abi.rs",
        "tests/tween_golden.rs",
        "tests/tween_v1.h",
        "tests/vector23_api.h",
        "tests/vector23_golden.rs",
    ]
    .iter()
    .map(|f| format!("native/pure_core/{f}"))
    .collect();
    for f in [
        "all-aci.dxf",
        "capture.json",
        "color-sentinel.dxf",
        "decoder-mixed.dxf",
        "decoder-no-layers.dxf",
        "empty.dxf",
        "key-alias.dxf",
        "latin1.dxf",
        "mixed-closed.dxf",
        "poly-one.dxf",
        "poly-open.dxf",
        "poly-zero.dxf",
        "random-coordinates.bin",
        "random-floats.dxf",
        "short-poly-chain.dxf",
        "signed-exponents.dxf",
        "spline-closed.dxf",
        "unicode-frame.utf8",
        "units-Angstroms.dxf",
        "units-Centimeters.dxf",
        "units-Decimeters.dxf",
        "units-Dekameters.dxf",
        "units-Feet.dxf",
        "units-Gigameters.dxf",
        "units-Hectometers.dxf",
        "units-Inches.dxf",
        "units-Kilometers.dxf",
        "units-Meters.dxf",
        "units-Microinches.dxf",
        "units-Microns.dxf",
        "units-Miles.dxf",
        "units-Millimeters.dxf",
        "units-Mils.dxf",
        "units-Nanometers.dxf",
        "units-UnknownUnit.dxf",
        "units-Yards.dxf",
        "units-default.dxf",
        "units-empty.dxf",
    ] {
        files.insert(format!("native/pure_core/tests/fixtures/dxf_writer23/{f}"));
    }
    files
}

fn round23_closure(p: &Value) -> Result<(), String> {
    let files = round23_native_files();
    require(
        files.is_subset(&closure(p)?),
        "round-23 files outside closure",
    )?;
    require(
        files.is_subset(&set(&p["NATIVE_FILES"])),
        "round-23 files not public",
    )?;
    let suites = set(&p["RUST_INTEGRATION_SUITES"]);
    for s in [
        "dxf_owned",
        "vector23_golden",
        "tween_golden",
        "obj_legacy_abi",
        "encoder_legacy_abi",
    ] {
        require(suites.contains(s), format!("suite {s}"))?;
    }
    let (pytests, tests) = (set(&p["PURE_CORE_PYTESTS"]), set(&p["TEST_FILES"]));
    for host in ROUND23_HOSTS {
        require(
            pytests.contains(host) && tests.contains(host),
            format!("host {host}"),
        )?;
    }
    let modules = recursive(p, "narwhal3d");
    for m in [
        "narwhal3d/native_dxf.py",
        "narwhal3d/native_vector_export.py",
    ] {
        require(modules.contains(m), format!("module {m}"))?;
    }
    require(
        p["PURE_CORE_RETIREMENT_IDENTITY"]["retirement_abi"] == 26,
        "retirement ABI",
    )?;
    let exports = set(&p["PURE_CORE_RETIREMENT_EXPORTS"]);
    for name in ROUND23_ADDED {
        require(exports.contains(&exported(name)), format!("export {name}"))?;
    }
    Ok(())
}

#[test]
fn round23_sources_headers_data_hosts_and_exports_are_public() {
    let mut mutants: Vec<(String, Value)> = ROUND23_HOSTS
        .iter()
        .map(|h| (h.to_string(), without(&policy(), "PURE_CORE_PYTESTS", h)))
        .collect();
    mutants.extend(ROUND23_ADDED.iter().map(|e| {
        (
            e.to_string(),
            without(&policy(), "PURE_CORE_RETIREMENT_EXPORTS", &exported(e)),
        )
    }));
    load_bearing(round23_closure, mutants);
}

fn dxf23_capture_guards(p: &Value) -> Result<(), String> {
    let paths: BTreeSet<String> = round23_native_files()
        .into_iter()
        .filter(|f| f.contains("/dxf_writer23/"))
        .collect();
    let frozen: BTreeSet<String> = p["FROZEN_DXF23_FILES"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    require(
        frozen == paths,
        "FROZEN_DXF23_FILES differs from the captures",
    )?;
    let audit = |path: &str, mode: &str, data: Vec<u8>| {
        let entries = BTreeMap::from([(path.to_string(), (mode.to_string(), data))]);
        tools::audit_entries(&root(), &entries, false, p)
    };
    let scan = |path: &str, data: &[u8]| tools::frozen_scan("frozen_dxf23_scan", path, data, p);
    for path in &paths {
        let data = fs::read(root().join(path)).unwrap();
        require(
            audit(path, "100644", data.clone()).is_empty(),
            format!("{path} rejected"),
        )?;
        require(
            !audit(path, "120000", data.clone()).is_empty(),
            format!("{path} symlink admitted"),
        )?;
        let mut changed = data.clone();
        changed[0] ^= 1;
        let problems = audit(path, "100644", changed);
        require(
            problems
                .iter()
                .any(|e| e.contains("provenance hash mismatch")),
            format!("{path}: altered capture admitted: {problems:?}"),
        )?;
        require(
            scan("unregistered.dxf", &data) != scan(path, &data),
            format!("{path}: frozen scan ignores registration"),
        )?;
    }
    let path = "native/pure_core/tests/fixtures/dxf_writer23/units-default.dxf";
    let data = fs::read(root().join(path)).unwrap();
    require(
        !audit(&format!("{path}.unregistered"), "100644", data.clone()).is_empty(),
        "unregistered capture admitted",
    )?;
    let secret = tools::bytes(&tools::seq(&p["SECRET_MARKERS"])[0]);
    let mut changed = data;
    changed.extend_from_slice(&secret);
    let mut q = p.clone();
    q["FROZEN_DXF23_FILES"][path] = json!({"$tuple":[changed.len(), tools::sha(&changed)]});
    let entries = BTreeMap::from([(path.to_string(), ("100644".to_string(), changed))]);
    let errors = tools::audit_entries(&root(), &entries, false, &q);
    require(
        errors.iter().any(|e| e.contains("possible secret marker")),
        format!("raw secret in a frozen capture admitted: {errors:?}"),
    )
}

#[test]
fn exact_dxf_capture_audit_preserves_path_hash_and_raw_secret_guards() {
    // Python mutated `frozen_dxf23_scan` to a constant; here the registry is
    // emptied, which is what makes the scan treat every capture as unregistered.
    let mut emptied = policy();
    emptied["FROZEN_DXF23_FILES"] = json!({});
    load_bearing(
        dxf23_capture_guards,
        vec![("empty registry".into(), emptied)],
    );
}

fn round24_closure(p: &Value) -> Result<(), String> {
    let files: BTreeSet<String> = [
        "tests/data/preview24_linux.tsv",
        "tests/data/preview24_windows_msvc.tsv",
        "tests/data/preview24_windows_msvc.provenance.json",
        "tests/data/preview24_provenance.txt",
        "tests/dxf_reader24.h",
        "tests/dxf_reader24.rs",
        "tests/earclip24_api.h",
        "tests/earclip24_golden.rs",
        "tests/fixtures/dxf_reader24/README.md",
        "tests/fixtures/dxf_reader24/capture.json",
        "tests/fixtures/dxf_reader24/corpus.bin",
        "tests/fixtures/dxf_reader24/manifest.tsv",
        "tests/fixtures/earclip24_original.txt",
        "tests/fixtures/earclip24_provenance.json",
        "tests/fixtures/earclip24_safety.json",
        "tests/preview24_api.h",
        "tests/preview24_golden.rs",
    ]
    .iter()
    .map(|f| format!("native/pure_core/{f}"))
    .collect();
    require(
        files.is_subset(&closure(p)?),
        "round-24 files outside closure",
    )?;
    let native = set(&p["NATIVE_FILES"]);
    require(
        files.is_subset(&native) && native.contains(ROUND24_MODULE),
        "round-24 files not public",
    )?;
    require(
        set(&p["RUST_REQUIRED_MODULE_FILES"]).contains(ROUND24_MODULE),
        "round-24 module not required",
    )?;
    let suites = set(&p["RUST_INTEGRATION_SUITES"]);
    for s in ["earclip24_golden", "preview24_golden", "dxf_reader24"] {
        require(suites.contains(s), format!("suite {s}"))?;
    }
    let (pytests, tests) = (set(&p["PURE_CORE_PYTESTS"]), set(&p["TEST_FILES"]));
    for host in ROUND24_HOSTS {
        require(
            pytests.contains(host) && tests.contains(host),
            format!("host {host}"),
        )?;
    }
    require(
        tests.contains("spike/dxf_reader24_fixtures.py"),
        "fixture support not public",
    )?;
    let modules = recursive(p, "narwhal3d");
    for m in [
        "narwhal3d/native_preview.py",
        "narwhal3d/native_dxf_reader.py",
        "narwhal3d/dxf_reader.py",
    ] {
        require(modules.contains(m), format!("module {m}"))?;
    }
    let exports = set(&p["PURE_CORE_RETIREMENT_EXPORTS"]);
    for name in ROUND23_ADDED.iter().chain(&ROUND24_ADDED) {
        require(exports.contains(&exported(name)), format!("export {name}"))?;
    }
    let identity = &p["PURE_CORE_RETIREMENT_IDENTITY"];
    require(identity["retirement_abi"] == 26, "retirement ABI")?;
    // Derived, not pinned: the identity's export list is exactly the required set.
    require(
        set(&identity["retirement_exports"]) == exports,
        "retirement identity and required exports differ",
    )
}

#[test]
fn round24_header_data_producer_and_host_closure_is_real() {
    let base = policy();
    let mut mutants: Vec<(String, Value)> = ROUND24_ADDED
        .iter()
        .map(|e| {
            (
                e.to_string(),
                without(&base, "PURE_CORE_RETIREMENT_EXPORTS", &exported(e)),
            )
        })
        .collect();
    mutants.extend(
        ROUND24_HOSTS
            .iter()
            .map(|h| (h.to_string(), without(&base, "PURE_CORE_PYTESTS", h))),
    );
    mutants.push((
        "fixture support".into(),
        without(&base, "TEST_FILES", "spike/dxf_reader24_fixtures.py"),
    ));
    let mut no_modules = base.clone();
    no_modules["RUST_REQUIRED_MODULE_FILES"] = json!([]);
    mutants.push(("required modules".into(), no_modules));
    let mut stale = base.clone();
    stale["PURE_CORE_RETIREMENT_IDENTITY"]["retirement_abi"] = json!(23);
    mutants.push(("retirement ABI 23".into(), stale));
    load_bearing(round24_closure, mutants);
}

fn dxf_legacy_closure(p: &Value) -> Result<(), String> {
    let files: BTreeSet<String> = DXF_LEGACY_FILES.iter().map(|s| s.to_string()).collect();
    require(
        files.is_subset(&closure(p)?),
        "legacy decoder outside closure",
    )?;
    require(
        files.is_subset(&set(&p["NATIVE_FILES"])),
        "legacy decoder not public",
    )?;
    require(
        set(&p["RUST_INTEGRATION_SUITES"]).contains("dxf_legacy_abi"),
        "legacy decoder suite omitted",
    )
}

#[test]
fn legacy_decoder_coverage_is_in_rust_and_public() {
    load_bearing(
        dxf_legacy_closure,
        vec![(
            "dxf_legacy_abi".into(),
            without(&policy(), "RUST_INTEGRATION_SUITES", "dxf_legacy_abi"),
        )],
    );
}

// -- actual ABI (formerly ActualRound23ProbeTests / ActualRound24ProbeTests) --

fn library() -> PathBuf {
    static LIB: OnceLock<PathBuf> = OnceLock::new();
    LIB.get_or_init(|| {
        if let Some(p) = std::env::var_os("NARWHAL_PURE_CORE") {
            return PathBuf::from(p);
        }
        let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("pure-core-packaging");
        let args: Vec<String> = [
            "cargo",
            "build",
            "--release",
            "--locked",
            "--offline",
            "-j2",
            "--manifest-path",
        ]
        .iter()
        .map(|s| s.to_string())
        .chain([
            crate_dir().join("Cargo.toml").display().to_string(),
            "--target-dir".into(),
            target.display().to_string(),
        ])
        .collect();
        let (code, out, err) = gate::execute(&args, &root(), None, None, 900).unwrap();
        assert_eq!(code, 0, "{out}{err}");
        target.join("release/libnarwhal_pure_core.so")
    })
    .clone()
}

fn probe(library: &Path, name: &str) -> Result<Value, String> {
    let q = json!({"op":"pure_probe","root":root(),"library":library,"name":name});
    let (code, out, err) = gate::execute(
        &[
            env!("CARGO_BIN_EXE_narwhal-source-tools").into(),
            "rpc".into(),
        ],
        &root(),
        None,
        Some(&serde_json::to_vec(&q).unwrap()),
        120,
    )?;
    if code != 0 {
        return Err(format!("{code}: {err}"));
    }
    let reply: Value = serde_json::from_str(&out).map_err(|e| e.to_string())?;
    if reply["ok"] != true {
        return Err(reply["error"].to_string());
    }
    Ok(reply["value"].clone())
}

/// One dynamic symbol: (file offset of its .dynsym entry, st_value, st_size,
/// (sh_addr, sh_offset) of the section that holds it).
type Export = (usize, u64, u64, (u64, u64));
fn u16_at(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(d[o..o + 2].try_into().unwrap())
}
fn u32_at(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}
fn u64_at(d: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(d[o..o + 8].try_into().unwrap())
}
/// Test-only ELF64 metadata, not a loader. Localizing a dynsym entry hides it from
/// dlsym while keeping internal relocations, so a healthy parser stays loadable.
fn elf_exports(d: &[u8]) -> BTreeMap<String, Export> {
    assert_eq!(
        &d[..6],
        b"\x7fELF\x02\x01",
        "Linux little-endian ELF64 required"
    );
    let (offset, stride, count) = (
        u64_at(d, 40) as usize,
        u16_at(d, 58) as usize,
        u16_at(d, 60) as usize,
    );
    assert!(stride == 64 && offset + stride * count <= d.len());
    let section = |i: usize| offset + i * stride;
    let mut out = BTreeMap::new();
    for s in (0..count).map(section) {
        if u32_at(d, s + 4) != 11 {
            continue; // SHT_DYNSYM
        }
        let strtab = section(u32_at(d, s + 40) as usize);
        let (str_off, str_size) = (
            u64_at(d, strtab + 24) as usize,
            u64_at(d, strtab + 32) as usize,
        );
        let (sym_off, sym_size, entsize) = (
            u64_at(d, s + 24) as usize,
            u64_at(d, s + 32) as usize,
            u64_at(d, s + 56) as usize,
        );
        for entry in (sym_off..sym_off + sym_size).step_by(entsize) {
            let (name, info, index) = (
                u32_at(d, entry) as usize,
                d[entry + 4],
                u16_at(d, entry + 6) as usize,
            );
            if !(0 < index && index < count && info >> 4 != 0) {
                continue;
            }
            let begin = str_off + name;
            let end = begin
                + d[begin..str_off + str_size]
                    .iter()
                    .position(|&b| b == 0)
                    .expect("terminated symbol");
            let holder = section(index);
            out.insert(
                String::from_utf8(d[begin..end].to_vec()).unwrap(),
                (
                    entry,
                    u64_at(d, entry + 8),
                    u64_at(d, entry + 16),
                    (u64_at(d, holder + 16), u64_at(d, holder + 24)),
                ),
            );
        }
    }
    out
}

struct Copy {
    dir: PathBuf,
    original: Vec<u8>,
    entries: BTreeMap<String, Export>,
    parse_identity: Value,
}
impl Copy {
    fn new(tag: &str) -> Self {
        let original = fs::read(library()).unwrap();
        let entries = elf_exports(&original);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("pure-owned-{tag}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let parse_identity = tools::wire(&gate::metadata()["PURE_CORE_PARSE_IDENTITY"]);
        Self {
            dir,
            original,
            entries,
            parse_identity,
        }
    }
    fn hide(&self, data: &mut [u8], name: &str) {
        data[self.entries[&exported(name)].0 + 4] &= 0x0f;
    }
    /// Make an export a no-op returning 0 (`xor eax,eax; ret`).
    fn no_write(&self, data: &mut [u8], name: &str) {
        let (_, value, size, (addr, off)) = self.entries[&exported(name)];
        assert!(size >= 3);
        assert_eq!(u16_at(data, 18), 62, "x86-64 machine");
        let at = (off + value - addr) as usize;
        data[at..at + 3].copy_from_slice(b"\x31\xc0\xc3");
    }
    /// Point `alias`'s dynsym value/size at `target`'s code.
    fn alias(&self, data: &mut [u8], alias: &str, target: &str) {
        let entry = self.entries[&exported(alias)].0;
        let (_, value, size, _) = self.entries[&exported(target)];
        data[entry + 8..entry + 16].copy_from_slice(&value.to_le_bytes());
        data[entry + 16..entry + 24].copy_from_slice(&size.to_le_bytes());
    }
    fn refused_with_parser_intact(&self, label: &str, data: &[u8]) {
        let copied = self.dir.join("core.so");
        fs::write(&copied, data).unwrap();
        assert_eq!(
            probe(&copied, "PURE_CORE_PARSE_PROBE").unwrap(),
            self.parse_identity,
            "{label}: parser broken"
        );
        let refusal = probe(&copied, "PURE_CORE_RETIREMENT_PROBE").expect_err(label);
        assert!(
            refusal.contains("required retirement"),
            "{label}: {refusal}"
        );
    }
}
impl Drop for Copy {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn matching_real_library_has_stable_parser_and_retirement_semantics() {
    let meta = tools::wire(&gate::metadata());
    assert_eq!(
        probe(&library(), "PURE_CORE_PARSE_PROBE").unwrap(),
        meta["PURE_CORE_PARSE_IDENTITY"]
    );
    assert_eq!(
        probe(&library(), "PURE_CORE_RETIREMENT_PROBE").unwrap(),
        meta["PURE_CORE_RETIREMENT_IDENTITY"]
    );
    // Every required export is a real dynamic symbol of the built library.
    let symbols = elf_exports(&fs::read(library()).unwrap());
    for name in tools::strings(&meta["PURE_CORE_RETIREMENT_EXPORTS"]) {
        assert!(symbols.contains_key(&name), "{name} not exported");
    }
}

#[test]
fn stale_libraries_missing_any_new_export_refused_with_parser_working() {
    let c = Copy::new("missing");
    let exports = set(&policy()["PURE_CORE_RETIREMENT_EXPORTS"]);
    let introduced24: Vec<&str> = ROUND24_ADDED
        .iter()
        .copied()
        .filter(|n| !ROUND24_PREEXISTING.contains(n))
        .collect();
    let mut cases: Vec<Vec<&str>> = ROUND23_ADDED
        .iter()
        .chain(&ROUND24_ADDED)
        .map(|n| vec![*n])
        .collect();
    cases.push(ROUND23_ADDED.to_vec()); // a whole stale round-22 library
    cases.push(introduced24); // a whole stale round-23 library
    for missing in cases {
        let mut data = c.original.clone();
        for name in &missing {
            assert!(exports.contains(&exported(name)));
            c.hide(&mut data, name);
        }
        c.refused_with_parser_intact(&format!("missing {missing:?}"), &data);
    }
}

#[test]
fn no_write_semantic_exports_and_wrong_owned_versions_refused() {
    let c = Copy::new("nowrite");
    let no_write = ROUND23_ADDED
        .iter()
        .chain(&ROUND24_ADDED)
        .filter(|n| !n.ends_with("abi_version") && **n != "vector_free_v1");
    for name in no_write {
        let mut data = c.original.clone();
        c.no_write(&mut data, name);
        c.refused_with_parser_intact(&format!("no-write {name}"), &data);
    }
    for (alias, target) in [
        ("dxf_owned_abi_version", "abi_version"),
        ("dxf_reader24_abi_version", "dxf_owned_abi_version"),
    ] {
        let mut data = c.original.clone();
        c.alias(&mut data, alias, target);
        c.refused_with_parser_intact(&format!("{alias} reports {target}"), &data);
    }
}
