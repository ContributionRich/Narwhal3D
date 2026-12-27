use narwhal_source_tools::geometry_artifact_receipt::{dispatch, EXPORTS, REQUIRED_SOURCE};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "narwhal-geometry-receipt-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn good_packet() -> Value {
    json!({
        "abi": 4,
        "capabilities": 16383,
        "exports": &EXPORTS[..],
        "join_semantics": {"suite": "exact Join startup", "exact_faces": 3, "closed": true, "operand_count": 3, "recipe_verified": true},
        "cap_semantics": {"suite": "exact Cap startup", "exact_faces": 3, "closed": true, "recipe_verified": true, "supervised": true, "shifted_cone": true},
    })
}

struct Fixture {
    dir: PathBuf,
    root: PathBuf,
    binary: PathBuf,
    record: Value,
}

fn fixture(tag: &str) -> Fixture {
    let base = temp_dir(tag);
    let root = base.join("root");
    let crate_dir = root.join("native/geometry_core");
    for name in REQUIRED_SOURCE {
        let path = crate_dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "source closure fixture").unwrap();
    }
    crate_dir
        .join("src/join.rs")
        .pipe_write("exact join source");
    crate_dir
        .join("cpp/join_adapter.inc")
        .pipe_write("exact join adapter");
    let binary = base.join("libnarwhal_geometry_core.so");
    fs::write(&binary, b"qualified synthetic identity").unwrap();
    let inputs = dispatch(&json!({
        "op": "geometry_artifact_receipt", "action": "inventory",
        "geometry_root": root.to_str().unwrap(),
    }))
    .unwrap();
    let record = json!({
        "inputs": inputs,
        "sha256": narwhal_source_tools::sha(&fs::read(&binary).unwrap()),
        "geometry_core": good_packet(),
    });
    fs::write(
        base.join("geometry-core-source.json"),
        serde_json::to_string(&record).unwrap(),
    )
    .unwrap();
    Fixture {
        dir: base,
        root,
        binary,
        record,
    }
}

trait PipeWrite {
    fn pipe_write(&self, contents: &str);
}
impl PipeWrite for Path {
    fn pipe_write(&self, contents: &str) {
        fs::write(self, contents).unwrap();
    }
}

fn verify(f: &Fixture) -> Result<Value, String> {
    dispatch(&json!({
        "op": "geometry_artifact_receipt", "action": "verify_source",
        "directory": f.dir.to_str().unwrap(),
        "geometry_root": f.root.to_str().unwrap(),
    }))
}

#[test]
fn receipt_binds_source_binary_and_exact_join_cap() {
    let f = fixture("good");
    assert_eq!(verify(&f).unwrap(), f.record);
    // Changed producer source: hashes no longer bind.
    let source = f.root.join("native/geometry_core/src/join.rs");
    source.pipe_write("changed producer");
    let error = verify(&f).unwrap_err();
    assert!(error.contains("source/binary receipt differs"), "{error}");
    source.pipe_write("exact join source");
    assert_eq!(verify(&f).unwrap(), f.record);
    // Missing required include.
    let include = f.root.join("native/geometry_core/cpp/join_adapter.inc");
    fs::remove_file(&include).unwrap();
    let error = verify(&f).unwrap_err();
    assert!(
        error.contains("missing geometry-core source: cpp/join_adapter.inc"),
        "{error}"
    );
    include.pipe_write("exact join adapter");
    // Capability mutant (hashes over source/binary stay valid).
    let mut bad = f.record.clone();
    bad["geometry_core"]["capabilities"] = json!(511);
    fs::write(
        f.dir.join("geometry-core-source.json"),
        serde_json::to_string(&bad).unwrap(),
    )
    .unwrap();
    let error = verify(&f).unwrap_err();
    assert!(error.contains("Join qualification"), "{error}");
    // Required producer mutation: shifted_cone=false while every hash stays
    // valid must refuse Cap admission.
    let mut bad = f.record.clone();
    bad["geometry_core"]["cap_semantics"]["shifted_cone"] = json!(false);
    fs::write(
        f.dir.join("geometry-core-source.json"),
        serde_json::to_string(&bad).unwrap(),
    )
    .unwrap();
    let error = verify(&f).unwrap_err();
    assert!(
        error.contains("supervised exact Cap qualification"),
        "{error}"
    );
    // Missing receipt refuses by name.
    fs::remove_file(f.dir.join("geometry-core-source.json")).unwrap();
    let error = verify(&f).unwrap_err();
    assert!(
        error.contains("missing regular geometry-core source receipt/library"),
        "{error}"
    );
}

#[test]
fn manifest_admission_uses_current_inventory() {
    let f = fixture("manifest");
    let inputs = dispatch(&json!({
        "op": "geometry_artifact_receipt", "action": "inventory",
        "geometry_root": f.root.to_str().unwrap(),
    }))
    .unwrap();
    let record = json!({"source_inputs": inputs, "geometry_core": good_packet()});
    let ok = dispatch(&json!({
        "op": "geometry_artifact_receipt", "action": "verify_manifest",
        "geometry_root": f.root.to_str().unwrap(), "record": record,
    }))
    .unwrap();
    assert_eq!(ok["ok"], true);
    for damaged in [
        json!({"geometry_core": good_packet()}),
        json!({"source_inputs": inputs}),
        json!({"source_inputs": inputs, "geometry_core": json!({"abi": 4})}),
    ] {
        assert!(dispatch(&json!({
            "op": "geometry_artifact_receipt", "action": "verify_manifest",
            "geometry_root": f.root.to_str().unwrap(), "record": damaged,
        }))
        .is_err());
    }
    let mut shifted = record.clone();
    shifted["geometry_core"]["cap_semantics"]["shifted_cone"] = json!(false);
    let error = dispatch(&json!({
        "op": "geometry_artifact_receipt", "action": "verify_manifest",
        "geometry_root": f.root.to_str().unwrap(), "record": shifted,
    }))
    .unwrap_err();
    assert!(error.contains("supervised exact Cap evidence"), "{error}");
}

#[cfg(unix)]
fn fake_child(dir: &Path, packet: &Value) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let script = dir.join("fake-child");
    let packet_json = dir.join("packet.json");
    fs::write(&packet_json, serde_json::to_string(packet).unwrap()).unwrap();
    fs::write(
        &script,
        format!("#!/bin/sh\nexec cat '{}'\n", packet_json.display()),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    script
}

#[cfg(unix)]
#[test]
fn probe_orchestrates_host_child_and_admits_packet() {
    let f = fixture("probe");
    let probe = |packet: &Value| {
        let child = fake_child(&f.dir, packet);
        dispatch(&json!({
            "op": "geometry_artifact_receipt", "action": "probe",
            "library": f.binary.to_str().unwrap(),
            "probe_root": f.root.to_str().unwrap(),
            "probe_command": [child.to_str().unwrap()],
        }))
    };
    assert_eq!(probe(&good_packet()).unwrap(), good_packet());
    // shifted_cone=false packet from the host child refuses, by name.
    let mut bad = good_packet();
    bad["cap_semantics"]["shifted_cone"] = json!(false);
    let error = probe(&bad).unwrap_err();
    assert!(
        error.contains("exact Join/Cap geometry admission failed"),
        "{error}"
    );
    assert!(error.contains("exact Cap SDK admission differs"), "{error}");
    let mut bad = good_packet();
    bad["join_semantics"] = json!(null);
    let error = probe(&bad).unwrap_err();
    assert!(
        error.contains("exact Join SDK admission differs"),
        "{error}"
    );
    // A missing child fails closed by name, never a fabricated packet.
    let error = dispatch(&json!({
        "op": "geometry_artifact_receipt", "action": "probe",
        "library": f.binary.to_str().unwrap(),
        "probe_root": f.root.to_str().unwrap(),
        "probe_command": [f.dir.join("no-such-child").to_str().unwrap()],
    }))
    .unwrap_err();
    assert!(
        error.contains("exact Join/Cap geometry admission failed"),
        "{error}"
    );
}

#[cfg(unix)]
#[test]
fn probe_refuses_oversized_host_child_output() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture("probe-oversized");
    let script = f.dir.join("fake-child-oversized");
    // One byte past the 8 MiB per-stream bound (the source-tools
    // process-output bound, as in pure_gate). The host child must be
    // refused by name, never buffered without limit and parsed.
    fs::write(
        &script,
        "#!/bin/sh\nhead -c 8388609 /dev/zero | tr '\\0' x\n",
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let error = dispatch(&json!({
        "op": "geometry_artifact_receipt", "action": "probe",
        "library": f.binary.to_str().unwrap(),
        "probe_root": f.root.to_str().unwrap(),
        "probe_command": [script.to_str().unwrap()],
    }))
    .unwrap_err();
    assert!(
        error.contains("exact Join/Cap geometry admission failed"),
        "{error}"
    );
    assert!(error.contains("output limit exceeded"), "{error}");
}

/// The real child against a built geometry core (NARWHAL_GEOMETRY_CORE_LIBRARY, with
/// its OCCT on LD_LIBRARY_PATH): the exact Join/Cap startup semantics are admitted
/// with no interpreter. The gate runs it with NARWHAL_GEOMETRY_PROBE_REQUIRE=1, which
/// turns an unset library into a failure instead of a skip.
#[cfg(unix)]
#[test]
fn real_child_admits_the_built_geometry_core() {
    let Ok(library) = std::env::var("NARWHAL_GEOMETRY_CORE_LIBRARY") else {
        assert!(
            std::env::var_os("NARWHAL_GEOMETRY_PROBE_REQUIRE").is_none(),
            "NARWHAL_GEOMETRY_PROBE_REQUIRE is set but NARWHAL_GEOMETRY_CORE_LIBRARY is not"
        );
        eprintln!("NARWHAL_GEOMETRY_CORE_LIBRARY unset: real geometry probe not run");
        return;
    };
    let f = fixture("probe-real");
    let packet = dispatch(&json!({
        "op": "geometry_artifact_receipt", "action": "probe",
        "library": library, "probe_root": f.root.to_str().unwrap(),
        "probe_command": [env!("CARGO_BIN_EXE_narwhal-source-tools"), "geometry-probe-child"],
    }))
    .unwrap();
    let mut expected = good_packet();
    // The library may carry capability bits beyond the required set.
    expected["capabilities"] = packet["capabilities"].clone();
    assert_eq!(packet, expected);
}
