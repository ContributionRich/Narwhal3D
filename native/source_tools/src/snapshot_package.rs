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
        return Err(
            "snapshot SDK packaging is Linux x86_64 only; Windows/macOS unqualified".into(),
        );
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
    #[test]
    fn release_snapshot_refused() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        output(Command::new("python3").args(["-I","-B","-c",r#"
import sys
sys.path.insert(0, sys.argv[1])
import assemble_linux_release as release
import fetch_locked
# If the release guard is removed, stop before SDK or filesystem side effects.
def forbidden(*a, **k): raise AssertionError('release guard bypassed')
fetch_locked.sdk_tool = forbidden
args = release.build_parser().parse_args(['--sdk-source', 'snapshot', '--version', '0.4.12', '--source-revision', 'a'*40, '--source-date-epoch', '1'])
try:
    release.assemble(args)
except release.ReleaseError as e:
    assert 'snapshot SDK is not release-qualified' in str(e), str(e)
else:
    raise AssertionError('unqualified snapshot accepted for release')
"#]).arg(root.join("scripts"))).unwrap();
    }
    /// Python is unavoidable here: exercise the real extension admission boundary.
    #[test]
    #[ignore = "requires SNAPSHOT_PACKAGE_PYTHON, SNAPSHOT_INSTALLED, SNAPSHOT_OBSERVER_RECEIPT and SNAPSHOT_OBSERVER_LIBRARY"]
    fn snapshot_observer_admission() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let python = std::env::var("SNAPSHOT_PACKAGE_PYTHON").unwrap();
        let code = r#"
import importlib.util, json, os, pathlib, sys, types, unittest
from unittest.mock import patch
root=pathlib.Path(sys.argv[1]).resolve()
sys.path.insert(0, os.environ['SNAPSHOT_INSTALLED'])
def load(name, path):
    spec=importlib.util.spec_from_file_location(name,path)
    module=importlib.util.module_from_spec(spec); spec.loader.exec_module(module); return module
suite=load('observer_tests',root/'spike/test_document_registry_observer_loader.py')
suite.LIBRARY=pathlib.Path(os.environ['SNAPSHOT_OBSERVER_LIBRARY'])
suite.RECEIPT=pathlib.Path(os.environ['SNAPSHOT_OBSERVER_RECEIPT'])
assert unittest.TextTestRunner(stream=sys.stdout).run(unittest.defaultTestLoader.loadTestsFromTestCase(suite.LoaderTests)).wasSuccessful()
loader=suite.loader
marker=pathlib.Path(loader.host.__file__).resolve().parent.parent/'.narwhal-sdk-source.json'
assert marker.is_file()
selected=json.loads(marker.read_text())
assert loader._selected_hosts('linux-x86_64')=={'linux-x86_64':loader._SNAPSHOT['module_sha256']}
# Do not touch the installed marker even for ordinary refusal tests.
def refuses(module, tag='linux-x86_64'):
    try: module._selected_hosts(tag)
    except module.ObservationUnavailable: return
    raise AssertionError('SDK selection must refuse')
with patch.object(loader.Path,'exists',return_value=False):
    assert loader._selected_hosts('linux-x86_64')==loader._HOSTS
for key in ('wheel_sha256','module_sha256','receipt_sha256','sdk_source','legacy_evidence'):
    changed=dict(selected); changed[key]='wrong'
    with patch.object(loader.Path,'read_text',return_value=json.dumps(changed)):
        refuses(loader)
for tag in ('windows-x86_64','darwin-arm64'):
    refuses(loader,tag)
# Real assertion RED: removing marker correlation must fail the same negative probe.
source=(root/'narwhal3d/native_document_observer.py').read_text()
old="if tag != 'linux-x86_64' or selected != expected:"
assert source.count(old)==1
mutant=types.ModuleType('sdk_selection_mutant'); mutant.__file__=loader.__file__
exec(compile(source.replace(old,"if tag != 'linux-x86_64':"),loader.__file__,'exec'),mutant.__dict__)
with patch.object(mutant.Path,'read_text',return_value=json.dumps(dict(selected,receipt_sha256='wrong'))):
    try: refuses(mutant)
    except AssertionError as e: assert str(e)=='SDK selection must refuse'; print('marker-correlation assertion RED')
    else: raise AssertionError('marker mutation survived')
stager=load('snapshot_stager',root/'scripts/stage_document_observer.py')
assert stager.selected_host('linux-x86_64','stock')==loader._HOSTS['linux-x86_64']
assert stager.selected_host('linux-x86_64','snapshot')==loader._SNAPSHOT['module_sha256']
assert stager.selected_host('windows-x86_64','stock')==loader._HOSTS['windows-x86_64']
for tag,mode in [('windows-x86_64','snapshot'),('darwin-arm64','snapshot'),('linux-x86_64','automatic')]:
    try: stager.selected_host(tag,mode)
    except ValueError: pass
    else: raise AssertionError('unqualified stager selection accepted')
# Run the unchanged registry suite against the actual installed SDK and core.
import hashlib, shutil, subprocess, tempfile
core=pathlib.Path(os.environ['SNAPSHOT_CORE'])
command=[sys.executable,'-B',str(root/'spike/test_document_registry_observed_abi.py'),
         '--core',str(core),'--observer',str(suite.LIBRARY),'--receipt',str(suite.RECEIPT),'--mutations']
env=dict(os.environ,PYTHONPATH=os.environ['SNAPSHOT_INSTALLED'],PYTHONDONTWRITEBYTECODE='1')
result=subprocess.run(command,env=env,capture_output=True,text=True,timeout=60)
print(result.stdout+result.stderr)
assert result.returncode==0
sha=lambda p: hashlib.sha256(pathlib.Path(p).read_bytes()).hexdigest()
with tempfile.TemporaryDirectory(prefix='nw-final-observer-stage-') as folder:
    temp=pathlib.Path(folder); inputs=temp/'inputs'; inputs.mkdir()
    shutil.copy2(suite.LIBRARY,inputs/suite.LIBRARY.name)
    record=json.loads(suite.RECEIPT.read_text())
    record.pop('qualified_inputs',None)
    record['scope']='batch5 actual installed final SDK observer integration; component entries inherited, no lifetime admission'
    record['component_receipt_sha256']=sha(suite.RECEIPT)
    record['host']['extension']=loader.host.__file__
    record['integration_pid']=os.getpid()
    record['integration']={
        'loader':dict(status='GREEN',test_sha256=sha(root/'spike/test_document_registry_observer_loader.py')),
        'registry':dict(status='GREEN',test_sha256=sha(root/'spike/test_document_registry_observed_abi.py')),
        'loader_sha256':sha(root/'narwhal3d/native_document_observer.py'),
        'adapter_sha256':sha(root/'narwhal3d/native_object_registry.py'),
        'core_sha256':sha(core)}
    (inputs/'build.json').write_text(json.dumps(record))
    try: stager.validate(root,core.parent,'linux-x86_64',observer_directory=inputs,core_path=core)
    except ValueError: pass
    else: raise AssertionError('stock selection admitted snapshot observer')
    # Re-break stock routing in memory, never a candidate installed-source rewrite.
    stager_source=(root/'scripts/stage_document_observer.py').read_text()
    assert stager_source.count('return _HOSTS[platform]')==1
    mutant=types.ModuleType('snapshot_stager_mutant')
    exec(compile(stager_source.replace('return _HOSTS[platform]','return _SNAPSHOT_HOST'),str(root/'scripts/stage_document_observer.py'),'exec'),mutant.__dict__)
    def stock_refuses(module):
        try: module.validate(root,core.parent,'linux-x86_64',observer_directory=inputs,core_path=core)
        except ValueError: return
        raise AssertionError('stock selection admitted snapshot observer')
    try: stock_refuses(mutant)
    except AssertionError as e: assert str(e)=='stock selection admitted snapshot observer'; print('stager-stock-routing assertion RED')
    else: raise AssertionError('stock routing mutation survived')
    stock_refuses(stager)
    app=temp/'app'
    stager.stage(root,core.parent,app,'linux-x86_64',observer_directory=inputs,core_path=core,sdk_source='snapshot')
    staged=app/'narwhal3d/native/document-observer'
    observer=loader.load_candidate(staged/suite.LIBRARY.name,staged/'build.json')
    assert observer.observe(loader.r3.File3dm())==b'NWOBS01\0\0\0\0\0'
    assert observer.master_lifetime() is None
    output=root/'artifacts/batch5-final-observer-integration.json'
    output.write_text(json.dumps(record,indent=2)+'\n')
    print('unmodified production snapshot stager + compact receipt loader GREEN; stock refusal GREEN')
# Argument refusal occurs before any native capability or child experiment.
refusal=subprocess.run([sys.executable,'-B',str(root/'native/document_observer/test_master_lifetime.py'),
    '--ordinary-only','--unload-child'],capture_output=True,text=True,timeout=10)
assert refusal.returncode==2 and '--ordinary-only refuses unload/shutdown children' in refusal.stderr
print('ordinary-only unload-argument refusal GREEN (no unload invoked)')
print('snapshot marker, stock default, nonLinux refusal and restored loader GREEN')
"#;
        let result = output(
            Command::new(python)
                .args(["-I", "-B", "-c", code])
                .arg(root),
        )
        .unwrap();
        println!("{}", String::from_utf8_lossy(&result));
    }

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
