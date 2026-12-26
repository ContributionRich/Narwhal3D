//! Source-integrity, bounded-build and TLS trust store controls for the document
//! observer gate. Replaces `spike/test_document_observer_gate.py` with Rust coverage.

use compact_observer_check::{
    gate::{self, download_command, gate_run_spec, resolve_ca_bundle},
    staging::sha256_file,
};
use flate2::{Compression, write::GzEncoder};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

struct TempDir(PathBuf);
impl TempDir {
    fn new(prefix: &str) -> Self {
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "{prefix}{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_single_file_tar_gz(archive_path: &Path, member_name: &str, payload: &[u8]) {
    let mut header = [0u8; 512];
    let name_bytes = member_name.as_bytes();
    header[..name_bytes.len()].copy_from_slice(name_bytes);
    header[100..108].copy_from_slice(b"0000644\0");
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    let size_octal = format!("{:011o}\0", payload.len());
    header[124..136].copy_from_slice(size_octal.as_bytes());
    header[136..148].copy_from_slice(b"00000000000\0");
    header[148..156].copy_from_slice(b"        ");
    header[156] = b'0';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    let checksum: u32 = header.iter().map(|b| u32::from(*b)).sum();
    let chk = format!("{checksum:06o}\0 ");
    header[148..156].copy_from_slice(chk.as_bytes());

    let file = fs::File::create(archive_path).unwrap();
    let mut encoder = GzEncoder::new(file, Compression::default());
    encoder.write_all(&header).unwrap();
    encoder.write_all(payload).unwrap();
    let rem = payload.len() % 512;
    if rem != 0 {
        encoder.write_all(&vec![0u8; 512 - rem]).unwrap();
    }
    encoder.write_all(&[0u8; 1024]).unwrap();
    encoder.finish().unwrap();
}

struct GateFixture {
    _temp: TempDir,
    archive: PathBuf,
    tree: PathBuf,
    file_path: PathBuf,
    pin: String,
}

impl GateFixture {
    fn new() -> Self {
        let temp = TempDir::new("observer-gate-");
        let archive = temp.0.join("source.tar.gz");
        let tree = temp.0.join("source");
        let file_path = tree.join("src/bindings/fixture.h");
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        let bytes = b"qualified source\n";
        fs::write(&file_path, bytes).unwrap();
        write_single_file_tar_gz(&archive, "rhino3dm-8.35.0/src/bindings/fixture.h", bytes);
        let pin = sha256_file(&archive).unwrap();
        Self {
            _temp: temp,
            archive,
            tree,
            file_path,
            pin,
        }
    }
}

#[test]
fn matching_archive_and_extracted_source() {
    let fx = GateFixture::new();
    let inputs = gate::verify_sources(&fx.archive, &fx.tree, &fx.pin).unwrap();
    assert_eq!(inputs.len(), 1);
    assert!(inputs.contains_key("src/bindings/fixture.h"));
}

#[test]
fn wrong_archive_refuses() {
    let fx = GateFixture::new();
    let err = gate::verify_sources(&fx.archive, &fx.tree, &"0".repeat(64)).unwrap_err();
    assert!(err.contains("archive hash mismatch"), "{err}");
}

#[test]
fn changed_extracted_source_refuses() {
    let fx = GateFixture::new();
    fs::write(&fx.file_path, b"unreviewed source\n").unwrap();
    let err = gate::verify_sources(&fx.archive, &fx.tree, &fx.pin).unwrap_err();
    assert!(err.contains("modified/missing"), "{err}");
}

#[test]
fn compiler_has_memory_time_and_shared_lock_bounds() {
    let root = Path::new("/opt/nw-root");
    let lock_dir = Path::new("/var/tmp/custom-locks");
    let spec = gate_run_spec(
        root,
        &["compiler".into(), "input".into()],
        30,
        true,
        lock_dir,
        Some("systemd"),
    );
    let expected_lock = lock_dir
        .join("narwhal3d-heavy-build.lock")
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        &spec.argv[..4],
        &["flock", "-w", "120", expected_lock.as_str()]
    );
    assert!(spec.argv.iter().any(|a| a == "MemoryMax=1024M"));
    assert!(spec.argv.iter().any(|a| a == "MemorySwapMax=0"));
    assert!(spec.argv.iter().any(|a| a == "30s"));
    assert_eq!(
        spec.env.get("CARGO_BUILD_JOBS").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        spec.env
            .get("CMAKE_BUILD_PARALLEL_LEVEL")
            .map(String::as_str),
        Some("1")
    );
    assert_eq!(spec.timeout_seconds, 170);
}

#[test]
fn no_store_loads_the_first_existing_system_bundle() {
    let temp = TempDir::new("observer-tls-");
    let first = temp.0.join("first.pem");
    let second = temp.0.join("second.pem");
    fs::write(&first, "first\n").unwrap();
    fs::write(&second, "second\n").unwrap();
    let missing = temp.0.join("missing.pem");
    let bundles = [
        missing.to_string_lossy().into_owned(),
        first.to_string_lossy().into_owned(),
        second.to_string_lossy().into_owned(),
    ];
    let refs: Vec<&str> = bundles.iter().map(String::as_str).collect();
    let plan = resolve_ca_bundle(None, None, None, None, &refs);
    assert_eq!(
        plan.cafile_override.as_deref(),
        Some(first.to_string_lossy().as_ref())
    );
    assert!(plan.verify_tls);
    assert!(plan.check_hostname);
}

#[test]
fn explicit_cert_file_or_dir_is_kept() {
    let temp = TempDir::new("observer-tls-");
    let first = temp.0.join("first.pem");
    let second = temp.0.join("second.pem");
    fs::write(&first, "first\n").unwrap();
    fs::write(&second, "second\n").unwrap();
    let first_s = first.to_string_lossy().into_owned();
    let second_s = second.to_string_lossy().into_owned();
    let dir_s = temp.0.to_string_lossy().into_owned();
    let bundles = [first_s.as_str(), second_s.as_str()];

    let p1 = resolve_ca_bundle(Some(&second_s), None, None, None, &bundles);
    assert_eq!(p1.cafile_override, None);
    assert!(p1.verify_tls && p1.check_hostname);

    let p2 = resolve_ca_bundle(None, Some(&dir_s), None, None, &bundles);
    assert_eq!(p2.cafile_override, None);
    assert!(p2.verify_tls && p2.check_hostname);
}

#[test]
fn configured_default_store_is_kept() {
    let temp = TempDir::new("observer-tls-");
    let first = temp.0.join("first.pem");
    let second = temp.0.join("second.pem");
    fs::write(&first, "first\n").unwrap();
    fs::write(&second, "second\n").unwrap();
    let first_s = first.to_string_lossy().into_owned();
    let second_s = second.to_string_lossy().into_owned();
    let dir_s = temp.0.to_string_lossy().into_owned();
    let bundles = [first_s.as_str(), second_s.as_str()];

    let p1 = resolve_ca_bundle(None, None, Some(&second_s), None, &bundles);
    assert_eq!(p1.cafile_override, None);
    assert!(p1.verify_tls && p1.check_hostname);

    let p2 = resolve_ca_bundle(None, None, None, Some(&dir_s), &bundles);
    assert_eq!(p2.cafile_override, None);
    assert!(p2.verify_tls && p2.check_hostname);
}

#[test]
fn no_store_and_no_bundle_still_verifies() {
    let temp = TempDir::new("observer-tls-");
    let missing = temp.0.join("missing.pem").to_string_lossy().into_owned();
    let plan = resolve_ca_bundle(None, None, None, None, &[missing.as_str()]);
    assert_eq!(plan.cafile_override, None);
    assert!(plan.verify_tls);
    assert!(plan.check_hostname);
}

#[test]
fn download_command_uses_verified_tls_and_never_disables_checks() {
    let temp = TempDir::new("observer-tls-");
    let first = temp.0.join("first.pem");
    fs::write(&first, "first\n").unwrap();
    let first_s = first.to_string_lossy().into_owned();
    let plan = resolve_ca_bundle(None, None, None, None, &[first_s.as_str()]);
    let cmd = download_command(gate::SDIST_URL, &temp.0.join("out.tar.gz"), &plan);
    assert!(!cmd.iter().any(|t| t == "-k" || t == "--insecure"));
    assert!(
        cmd.windows(2)
            .any(|w| w[0] == "--cacert" && w[1] == first_s)
    );
    assert!(cmd.iter().any(|t| t == "--max-filesize"));
}

#[test]
fn gate_builds_the_compact_proof_inputs_before_qualifying() {
    let root = Path::new("/src");
    let steps = gate::compact_proof_steps(
        root,
        Path::new("/w/rhino3dm-8.35.0"),
        Path::new("/w/on-observe-pic"),
        Path::new("/w/target"),
        Path::new("/w"),
    );
    let argv: Vec<Vec<&str>> = steps
        .steps
        .iter()
        .map(|step| step.argv.iter().map(String::as_str).collect())
        .collect();
    assert_eq!(
        argv[0],
        [
            "cargo",
            "+1.95.0",
            "build",
            "--manifest-path",
            "/src/native/document_observer/tests/Cargo.toml",
            "--locked",
            "--offline",
            "--target-dir",
            "/w/target",
            "--bin",
            "compact-observer-check",
            "--bin",
            "model_bounds",
        ]
    );
    assert_eq!(
        argv[1],
        [
            "g++",
            "-std=c++17",
            "-O2",
            "-I/w/rhino3dm-8.35.0/src/lib/opennurbs",
            "/src/native/document_observer/tests/model_fixture.cpp",
            "-Wl,--start-group",
            "/w/on-observe-pic/libopennurbsStatic.a",
            "/w/on-observe-pic/android_uuid/libandroid_uuid.a",
            "/w/on-observe-pic/freetype263/libopennurbs_public_freetype.a",
            "/w/on-observe-pic/zlib/libzlib.a",
            "-Wl,--end-group",
            "-lpthread",
            "-o",
            "/w/compact-model-fixture",
        ]
    );
    // The fixture document is always written fresh, outside the heavy-build lock.
    assert_eq!(
        argv[2],
        ["/w/compact-model-fixture", "/w/compact-model-fixture.3dm"]
    );
    assert_eq!(
        steps
            .steps
            .iter()
            .map(|s| (s.seconds, s.heavy))
            .collect::<Vec<_>>(),
        [(600, true), (180, true), (180, false)]
    );
    assert_eq!(steps.fixture, Path::new("/w/compact-model-fixture.3dm"));
    assert_eq!(
        steps.checker,
        Path::new("/w/target/debug/compact-observer-check")
    );
    assert_eq!(
        steps.bounds_checker,
        Path::new("/w/target/debug/model_bounds")
    );
    // run_gate still builds and runs the compact proof; the CPython-extension
    // qualification that consumed it was retired with the previous desktop host (gate 51).
    let gate_src =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/gate.rs")).unwrap();
    assert_eq!(
        gate_src
            .matches("let compact = compact_proof_steps(&root, &tree, &build, &target, &work);")
            .count(),
        1
    );
    assert!(!gate_src.contains("run_qualify("));
}

#[test]
fn gate_takes_no_interpreter_or_python_headers() {
    for flag in ["--python", "--python-include"] {
        let raw = vec![flag.to_string(), "/x".to_string()];
        assert_eq!(
            gate::parse_gate_args(&raw).err().as_deref(),
            Some(format!("unrecognized argument: {flag}").as_str())
        );
    }
    assert!(!gate::GATE_USAGE.contains("--python"));
    let gate_src =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/gate.rs")).unwrap();
    for retired in ["Python.h", "tools/", "python3.13"] {
        assert!(!gate_src.contains(retired), "{retired}");
    }
}

#[test]
fn memory_bound_prefix_is_a_systemd_scope() {
    assert_eq!(
        compact_observer_check::bounds::memory_prefix(Path::new("/r"), "1024M", Some("systemd")),
        [
            "systemd-run",
            "--user",
            "--scope",
            "--quiet",
            "-p",
            "MemoryMax=1024M",
            "-p",
            "MemorySwapMax=0",
        ]
    );
}
