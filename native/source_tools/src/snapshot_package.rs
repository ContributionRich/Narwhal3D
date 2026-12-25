//! OURS: bounded local SDK installer. Pins are reviewed source, never supplied by a build.
//! Python is invoked only for pip and actual CPython import/extension-loader integration.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
const PINS: &str = include_str!("../../../packaging/linux-x86_64-snapshot-sdk.json");
fn hash(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn bytes(p: &Path) -> Result<Vec<u8>, String> {
    let m = fs::symlink_metadata(p).map_err(|e| format!("{}: {e}", p.display()))?;
    if !m.is_file() || m.len() > 64 * 1024 * 1024 {
        return Err(format!("not a bounded regular file: {}", p.display()));
    }
    fs::read(p).map_err(|e| e.to_string())
}
fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str, String> {
    v[k].as_str().ok_or(format!("missing {k}"))
}
fn same(v: &Value, pins: &Value, k: &str) -> Result<(), String> {
    if v.get(k).is_none() || v[k] != pins[k] {
        return Err(format!("receipt drift: {k}"));
    }
    Ok(())
}
fn receipt(v: &Value, pins: &Value, legacy: bool) -> Result<(), String> {
    if v["format"] != pins["receipt_format"] {
        return Err("receipt format drift".into());
    }
    for k in ["wheel", "wheel_sha256", "module_sha256", "sdist_sha256"] {
        same(v, pins, k)?;
    }
    match text(v, "format")? {
        "narwhal-rhino3dm-build-1" => {
            return Err("legacy snapshot receipts are not admitted; require schema 2".into());
        }
        "narwhal-rhino3dm-build-2" => {
            if legacy {
                return Err("schema-2 SDK requires no legacy evidence opt-in".into());
            }
            same(v, pins, "patch_sha256")?;
            let s = &v["source_provenance"];
            if s["format"] != "narwhal-rhino3dm-source-2"
                || s["patch_sha256"] != pins["patch_sha256"]
                || s["effective_snapshot_cpp_sha256"] != pins["snapshot_cpp_sha256"]
                || s["effective_source_sha256"] != pins["source_sha256"]
            {
                return Err("schema-2 source identity drift".into());
            }
            let inputs: Vec<(String, String)> =
                serde_json::from_value(s["effective_source_files"].clone())
                    .map_err(|e| e.to_string())?;
            if inputs.is_empty()
                || pins["source_file_count"].as_u64() != Some(inputs.len() as u64)
                || inputs.windows(2).any(|w| w[0].0 >= w[1].0)
                || inputs.iter().any(|(p, h)| {
                    p.starts_with('/')
                        || p.split('/').any(|c| c == ".." || c.is_empty())
                        || h.len() != 64
                        || !h.bytes().all(|c| c.is_ascii_hexdigit())
                })
                || !inputs.iter().any(|(p, h)| {
                    p == "src/bindings/bnd_narwhal_snapshot.cpp"
                        && Some(h.as_str()) == pins["snapshot_cpp_sha256"].as_str()
                })
                || s["effective_source_sha256"] != hash(&serde_json::to_vec(&inputs).unwrap())
            {
                return Err("schema-2 source inventory drift".into());
            }
        }
        _ => return Err("unsupported receipt schema".into()),
    }
    Ok(())
}
fn output(c: &mut Command) -> Result<Vec<u8>, String> {
    let o = c.output().map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(format!("{c:?}: {}", String::from_utf8_lossy(&o.stderr)));
    }
    Ok(o.stdout)
}
fn stock_pins() -> Value {
    let lock: Value =
        serde_json::from_str(include_str!("../../../packaging/linux-x86_64.lock.json")).unwrap();
    let a = lock["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "rhino3dm")
        .unwrap();
    json!({"schema":1,"platform":"linux-x86_64","abi":"cp313","receipt_format":"stock-unpatched-baseline","wheel":a["filename"],"wheel_sha256":a["sha256"],"module":"rhino3dm/_rhino3dm.cpython-313-x86_64-linux-gnu.so","module_sha256":lock["sdk_module_sha256"],"export":"-"})
}
fn check(build: &Path, pins: &Value, legacy: bool) -> Result<PathBuf, String> {
    if pins["schema"] != 1 || pins["platform"] != "linux-x86_64" || pins["abi"] != "cp313" {
        return Err("unsupported SDK platform/ABI".into());
    }
    if pins["receipt_format"] != "stock-unpatched-baseline" {
        let raw = bytes(&build.join("build.json"))?;
        if hash(&raw) != text(pins, "receipt_sha256")? {
            return Err("receipt SHA-256 drift".into());
        }
        let v: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
        receipt(&v, pins, legacy)?;
    }
    let wheel = build.join(text(pins, "wheel")?);
    if hash(&bytes(&wheel)?) != text(pins, "wheel_sha256")? {
        return Err("wheel SHA-256 drift".into());
    }
    let module = output(
        Command::new("unzip")
            .args(["-p"])
            .arg(&wheel)
            .arg(text(pins, "module")?),
    )?;
    if hash(&module) != text(pins, "module_sha256")? {
        return Err("wheel module SHA-256 drift".into());
    }
    Ok(wheel)
}
fn exports(module: &Path, symbol: &str) -> Result<(), String> {
    let symbols = output(
        Command::new("nm")
            .args(["-D", "--defined-only"])
            .arg(module),
    )?;
    let required = if symbol == "-" {
        "narwhal_rhino3dm_document_snapshot_v1"
    } else {
        symbol
    };
    let found = String::from_utf8_lossy(&symbols)
        .lines()
        .any(|l| l.split_whitespace().last() == Some(required));
    if found != (symbol != "-") {
        return Err(format!("missing defined SDK export {symbol}"));
    }
    Ok(())
}
fn verify_payload(
    build: &Path,
    target: &Path,
    python: &Path,
    pins: &Value,
    legacy: bool,
) -> Result<(), String> {
    let wheel = check(build, pins, legacy)?;
    let listing = output(Command::new("unzip").arg("-Z1").arg(&wheel))?;
    let mut expected = vec![];
    for name in String::from_utf8_lossy(&listing)
        .lines()
        .filter(|n| n.starts_with("rhino3dm/") && !n.ends_with('/'))
    {
        if name.split('/').any(|c| c == ".." || c.is_empty()) {
            return Err("unsafe wheel path".into());
        }
        let actual = bytes(&target.join(name))?;
        let original = output(Command::new("unzip").arg("-p").arg(&wheel).arg(name))?;
        if hash(&actual) != hash(&original) {
            return Err(format!("installed package drift: {name}"));
        }
        expected.push(name.to_owned());
    }
    fn inventory(root: &Path, p: &Path, out: &mut Vec<String>) -> Result<(), String> {
        for e in fs::read_dir(p).map_err(|e| e.to_string())? {
            let p = e.map_err(|e| e.to_string())?.path();
            let ty = fs::symlink_metadata(&p)
                .map_err(|e| e.to_string())?
                .file_type();
            if ty.is_dir() {
                inventory(root, &p, out)?;
            } else if ty.is_file() {
                out.push(
                    p.strip_prefix(root)
                        .unwrap()
                        .to_str()
                        .ok_or("non-UTF8 installed path")?
                        .to_owned(),
                );
            } else {
                return Err("installed package contains symlink/special file".into());
            }
        }
        Ok(())
    }
    let mut actual = vec![];
    inventory(target, &target.join("rhino3dm"), &mut actual)?;
    expected.sort();
    actual.sort();
    if expected != actual {
        return Err("unexpected installed package files".into());
    }
    let module = target.join(text(pins, "module")?);
    if hash(&bytes(&module)?) != text(pins, "module_sha256")? {
        return Err("installed module drift".into());
    }
    exports(&module, text(pins, "export")?)?;
    // Actual interpreter selection, import location, metadata and dynamic symbol lookup.
    output(Command::new(python).args(["-I","-B","-c",r#"
import sys, pathlib, ctypes, importlib.metadata
assert sys.version_info[:2] == (3, 13), 'SDK requires CPython 3.13'
sys.path.insert(0, sys.argv[1])
import rhino3dm._rhino3dm as m
assert pathlib.Path(m.__file__).resolve() == pathlib.Path(sys.argv[2]).resolve(), 'wrong imported SDK'
assert importlib.metadata.version('rhino3dm') == '8.35.0', 'wrong SDK metadata'
lib = ctypes.CDLL(m.__file__)
if sys.argv[3] == '-':
    assert not hasattr(lib, 'narwhal_rhino3dm_document_snapshot_v1'), 'stock baseline unexpectedly exports snapshot'
else:
    getattr(lib, sys.argv[3])
"#]).arg(target).arg(&module).arg(text(pins,"export")?))?;
    Ok(())
}
fn source_record(pins: &Value, legacy: bool) -> Value {
    json!({"schema":1,"sdk_source":if pins["export"]=="-" {"stock-unpatched-baseline"} else {"local-built-snapshot"},"platform":pins["platform"],"wheel_sha256":pins["wheel_sha256"],"module_sha256":pins["module_sha256"],"receipt_sha256":pins["receipt_sha256"],"legacy_evidence":legacy,"runtime_qualified":false})
}
fn verify(
    build: &Path,
    target: &Path,
    python: &Path,
    pins: &Value,
    legacy: bool,
) -> Result<(), String> {
    verify_payload(build, target, python, pins, legacy)?;
    // Existing qualified stock installations predate our local-build receipt. Their
    // immutable wheel + installed bytes + absent export are sufficient baseline identity.
    if pins["receipt_format"] == "stock-unpatched-baseline"
        && !target.join(".narwhal-sdk-source.json").exists()
    {
        return Ok(());
    }
    let record: Value = serde_json::from_slice(&bytes(&target.join(".narwhal-sdk-source.json"))?)
        .map_err(|e| e.to_string())?;
    if record != source_record(pins, legacy) {
        return Err("installed SDK receipt drift".into());
    }
    Ok(())
}
fn install(
    build: &Path,
    target: &Path,
    python: &Path,
    pins: &Value,
    legacy: bool,
) -> Result<(), String> {
    let wheel = check(build, pins, legacy)?;
    if target.is_symlink() {
        return Err("SDK target must not be a symlink".into());
    }
    if target.exists()
        && fs::read_dir(target).map_err(|e| e.to_string())?.any(|e| {
            e.map(|e| e.file_name().to_string_lossy().starts_with("rhino3dm"))
                .unwrap_or(true)
        })
    {
        return Err("SDK target already contains rhino3dm; use a fresh disposable prefix, not an installed runtime".into());
    }
    fs::create_dir_all(target).map_err(|e| e.to_string())?;
    output(
        Command::new(python)
            .args([
                "-I",
                "-B",
                "-m",
                "pip",
                "--disable-pip-version-check",
                "install",
                "--no-index",
                "--no-deps",
                "--no-compile",
                "--force-reinstall",
                "--target",
            ])
            .arg(target)
            .arg(wheel),
    )?;
    verify_payload(build, target, python, pins, legacy)?;
    let report = source_record(pins, legacy);
    fs::write(
        target.join(".narwhal-sdk-source.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}
fn run() -> Result<(), String> {
    if std::env::consts::OS != "linux" || std::env::consts::ARCH != "x86_64" {
        return Err("snapshot SDK packaging is Linux x86_64 only; Windows unqualified".into());
    }
    let mut a: Vec<String> = std::env::args().skip(1).collect();
    let legacy = a.last().map(String::as_str) == Some("--legacy-evidence");
    if legacy {
        a.pop();
    }
    if a.len() != 2 && a.len() != 4 {
        return Err("usage: snapshot-package check BUILD | install|verify BUILD EMPTY_TARGET PYTHON [--legacy-evidence]".into());
    }
    let stock = a[0].ends_with("-stock");
    if stock && legacy {
        return Err("legacy evidence is a snapshot-only option".into());
    }
    let pins: Value = if stock {
        stock_pins()
    } else {
        serde_json::from_str(PINS).unwrap()
    };
    let action = a[0].trim_end_matches("-stock");
    match action {
        "check" if a.len() == 2 => {
            check(Path::new(&a[1]), &pins, legacy)?;
        }
        "install" if a.len() == 4 => install(
            Path::new(&a[1]),
            Path::new(&a[2]),
            Path::new(&a[3]),
            &pins,
            legacy,
        )?,
        "verify" if a.len() == 4 => verify(
            Path::new(&a[1]),
            Path::new(&a[2]),
            Path::new(&a[3]),
            &pins,
            legacy,
        )?,
        _ => return Err("invalid snapshot-package arguments".into()),
    }
    println!("snapshot SDK checks passed; packaging evidence only, not runtime qualification");
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("snapshot-package: {e}");
        std::process::exit(1);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_receipt_drift() {
        // Historical validator fixture only; the current reviewed pins are schema 2.
        let mut p: Value = serde_json::from_str(PINS).unwrap();
        p["receipt_format"] = json!("narwhal-rhino3dm-build-1");
        p["legacy_patch_field_is_effective_cpp"] = json!(true);
        let mut v = json!({"format":p["receipt_format"],"wheel":p["wheel"],"wheel_sha256":p["wheel_sha256"],"module_sha256":p["module_sha256"],"sdist_sha256":p["sdist_sha256"],"patch_sha256":p["snapshot_cpp_sha256"]});
        assert!(receipt(&v, &p, false).is_err());
        assert!(receipt(&v, &p, true).is_err());
        for k in [
            "format",
            "wheel",
            "wheel_sha256",
            "module_sha256",
            "sdist_sha256",
            "patch_sha256",
        ] {
            let old = v[k].clone();
            v[k] = json!("wrong");
            assert!(receipt(&v, &p, true).is_err(), "{k}");
            v[k] = old;
        }
    }
    #[test]
    fn schema2() {
        let mut p: Value = serde_json::from_str(PINS).unwrap();
        p["receipt_format"] = json!("narwhal-rhino3dm-build-2");
        let inputs = vec![
            (
                "src/bindings/bnd_narwhal_snapshot.cpp",
                p["snapshot_cpp_sha256"].as_str().unwrap().to_owned(),
            ),
            ("src/other.cpp", hash(b"reviewed source")),
        ];
        // Synthetic inventory for isolated validator mutations, not a build receipt.
        p["source_sha256"] = json!(hash(&serde_json::to_vec(&inputs).unwrap()));
        p["source_file_count"] = json!(inputs.len());
        let mut v = json!({"format":p["receipt_format"],"wheel":p["wheel"],"wheel_sha256":p["wheel_sha256"],"module_sha256":p["module_sha256"],"sdist_sha256":p["sdist_sha256"],"patch_sha256":p["patch_sha256"],"source_provenance":{"format":"narwhal-rhino3dm-source-2","patch_sha256":p["patch_sha256"],"effective_snapshot_cpp_sha256":p["snapshot_cpp_sha256"],"effective_source_files":inputs,"effective_source_sha256":hash(&serde_json::to_vec(&inputs).unwrap())}});
        assert!(receipt(&v, &p, false).is_ok());
        assert!(receipt(&v, &p, true).is_err());
        // A self-consistent but unreviewed closure must not adapt the source pin.
        let mut drift = v.clone();
        drift["source_provenance"]["effective_source_files"][1][1] =
            json!(hash(b"unreviewed source"));
        assert!(receipt(&drift, &p, false).is_err()); // internal inventory digest
        drift["source_provenance"]["effective_source_sha256"] = json!(hash(
            &serde_json::to_vec(&drift["source_provenance"]["effective_source_files"]).unwrap()
        ));
        assert!(receipt(&drift, &p, false).is_err()); // independently reviewed source pin
        let mut wrong_count = p.clone();
        wrong_count["source_file_count"] = json!(3);
        assert!(receipt(&v, &wrong_count, false).is_err());
        v["source_provenance"]["effective_source_sha256"] = json!("wrong");
        assert!(receipt(&v, &p, false).is_err());
    }
}

#[cfg(test)]
mod producer_tests {
    use super::*;
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn registration() {
        let a: Value = serde_json::from_str(include_str!("audit.json")).unwrap();
        let p: Value = serde_json::from_str(include_str!("publication.json")).unwrap();
        assert!(a["REQUIRED"]["$set"]
            .as_array()
            .unwrap()
            .contains(&json!("native/source_tools/src/snapshot_package.rs")));
        assert!(a["REQUIRED"]["$set"]
            .as_array()
            .unwrap()
            .contains(&json!("packaging/linux-x86_64-snapshot-sdk.json")));
        assert!(p["NATIVE_FILES"]["$tuple"]
            .as_array()
            .unwrap()
            .contains(&json!("native/source_tools/src/snapshot_package.rs")));
    }
    #[test]
    fn bootstrap_source_receipts() {
        let script = include_str!("../../../scripts/bootstrap_dev_linux.sh");
        let producer = script
            .split("<<'PY'\n")
            .find(|s| s.starts_with("import hashlib\n"))
            .unwrap()
            .split("\nPY")
            .next()
            .unwrap();
        let root = std::env::temp_dir().join(format!("narwhal-sdk-marker-{}", std::process::id()));
        assert!(!root.exists());
        fs::create_dir(&root).unwrap();
        let _cleanup = Scratch(root.clone());
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let lock = source.join("packaging/linux-x86_64.lock.json");
        let pin_path = source.join("packaging/linux-x86_64-snapshot-sdk.json");
        let marker = root.join("runtime.json");
        let pins: Value = serde_json::from_str(PINS).unwrap();
        for mode in ["snapshot", "stock"] {
            output(
                Command::new("python3")
                    .args(["-I", "-B", "-c", producer])
                    .arg(&lock)
                    .arg(&marker)
                    .arg(mode)
                    .arg(&pin_path),
            )
            .unwrap();
            let record: Value = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
            assert_eq!(record["sdk_source"], mode);
            let selected = if mode == "snapshot" {
                pins.clone()
            } else {
                stock_pins()
            };
            assert_eq!(record["artifacts"]["rhino3dm"], selected["wheel_sha256"]);
            assert_eq!(record["sdk_module_sha256"], selected["module_sha256"]);
            if mode == "snapshot" {
                assert_eq!(record["sdk_receipt_sha256"], selected["receipt_sha256"]);
            }
        }
        let result = Command::new("bash")
            .arg(source.join("scripts/bootstrap_dev_linux.sh"))
            .arg("--offline")
            .arg("--runtime-dir")
            .arg(root.join("no-runtime"))
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr)
            .contains("explicit --sdk-source stock|snapshot required"));
        assert!(!root.join("no-runtime").exists());
        fs::remove_dir_all(root).unwrap();
    }
    // release_snapshot_refused moved to linux_release_tests.rs
    // (snapshot_sdk_is_refused_before_any_side_effect) with the Rust assembler.
    /// Real CPython/pip integration, not a mocked installer. Run explicitly on Linux.
    #[test]
    #[ignore = "requires explicit SNAPSHOT_PACKAGE_PYTHON, SNAPSHOT_PACKAGE_BUILD and SNAPSHOT_PACKAGE_STOCK fixtures"]
    fn disposable_installer() {
        let python = PathBuf::from(std::env::var("SNAPSHOT_PACKAGE_PYTHON").unwrap());
        let build = PathBuf::from(std::env::var("SNAPSHOT_PACKAGE_BUILD").unwrap());
        let stock = PathBuf::from(std::env::var("SNAPSHOT_PACKAGE_STOCK").unwrap());
        let pins: Value = serde_json::from_str(PINS).unwrap();
        let root =
            std::env::temp_dir().join(format!("narwhal-sdk-packaging-{}", std::process::id()));
        assert!(!root.exists());
        fs::create_dir(&root).unwrap();
        let _cleanup = Scratch(root.clone());
        let copy = root.join("build");
        fs::create_dir(&copy).unwrap();
        fs::copy(build.join("build.json"), copy.join("build.json")).unwrap();
        let name = text(&pins, "wheel").unwrap();
        fs::copy(build.join(name), copy.join(name)).unwrap();
        assert!(check(&copy, &pins, false).is_ok());
        assert!(check(&copy, &pins, true).is_err());
        // Whitespace-only receipt drift must be rejected independently of parsed fields.
        let original = fs::read(copy.join("build.json")).unwrap();
        let mut changed = original.clone();
        changed.push(b' ');
        fs::write(copy.join("build.json"), changed).unwrap();
        assert!(check(&copy, &pins, false).is_err());
        fs::write(copy.join("build.json"), original).unwrap();
        // Appending a byte preserves ZIP readability, but must fail the wheel pin.
        let wheel = fs::read(copy.join(name)).unwrap();
        let mut changed = wheel.clone();
        changed.push(0);
        fs::write(copy.join(name), changed).unwrap();
        assert!(check(&copy, &pins, false).is_err());
        fs::write(copy.join(name), wheel).unwrap();
        let target = root.join("snapshot");
        install(&copy, &target, &python, &pins, false).unwrap();
        assert!(target.join(".narwhal-sdk-source.json").is_file());
        verify(&copy, &target, &python, &pins, false).unwrap();
        let record = target.join(".narwhal-sdk-source.json");
        let original_record = fs::read(&record).unwrap();
        fs::write(&record, b"{}").unwrap();
        assert!(verify(&copy, &target, &python, &pins, false).is_err());
        fs::remove_file(&record).unwrap();
        assert!(verify(&copy, &target, &python, &pins, false).is_err());
        fs::write(&record, original_record).unwrap();
        assert!(install(&copy, &target, &python, &pins, false).is_err());
        let m = target.join(text(&pins, "module").unwrap());
        assert!(exports(&m, "narwhal_rhino3dm_document_snapshot_v1").is_ok());
        assert!(exports(&m, "narwhal_nonexistent_snapshot_export").is_err());
        let original = fs::read(&m).unwrap();
        fs::write(&m, b"wrong module").unwrap();
        assert!(verify(&copy, &target, &python, &pins, false).is_err());
        fs::write(&m, original).unwrap();
        let init = target.join("rhino3dm/__init__.py");
        let original = fs::read(&init).unwrap();
        let mut changed = original.clone();
        changed.extend_from_slice(b"\n# byte drift without changing import behavior\n");
        fs::write(&init, changed).unwrap();
        assert!(verify(&copy, &target, &python, &pins, false).is_err());
        fs::write(&init, original).unwrap();
        fs::write(target.join("rhino3dm/unexpected.py"), b"pass").unwrap();
        assert!(verify(&copy, &target, &python, &pins, false).is_err());
        fs::remove_file(target.join("rhino3dm/unexpected.py")).unwrap();
        // A wrong interpreter must not produce a success marker.
        let wrong = root.join("wrong-python");
        assert!(install(&copy, &wrong, Path::new("/bin/false"), &pins, false).is_err());
        assert!(!wrong.join(".narwhal-sdk-source.json").exists());
        // A real installer subprocess deliberately substitutes stock for the requested
        // patched wheel. Admission must fail inside install, before success is recorded.
        let shim = root.join("substitute-sdk");
        let stock_wheel = stock.join(stock_pins()["wheel"].as_str().unwrap());
        fs::write(&shim,format!("#!{}\nimport os, sys\na=sys.argv[1:]\nif 'pip' in a and 'install' in a: a[-1]={:?}\nos.execv({:?}, [{:?}]+a)\n",python.display(),stock_wheel.to_str().unwrap(),python.to_str().unwrap(),python.to_str().unwrap())).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o700)).unwrap();
        let substituted = root.join("substituted");
        assert!(install(&copy, &substituted, &shim, &pins, false).is_err());
        assert!(!substituted.join(".narwhal-sdk-source.json").exists());
        let base = root.join("stock");
        let sp = stock_pins();
        install(&stock, &base, &python, &sp, false).unwrap();
        verify(&stock, &base, &python, &sp, false).unwrap();
        assert!(verify(&copy, &base, &python, &pins, false).is_err());
        assert!(verify(&stock, &target, &python, &sp, false).is_err());
        verify(&copy, &target, &python, &pins, false).unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}
