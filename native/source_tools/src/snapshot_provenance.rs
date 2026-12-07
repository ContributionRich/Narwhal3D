//! OURS: content provenance, not a signature or runtime qualification.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn files(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let p = entry.map_err(|e| e.to_string())?.path();
        let ty = fs::symlink_metadata(&p)
            .map_err(|e| e.to_string())?
            .file_type();
        if ty.is_dir() {
            files(root, &p, out)?;
        } else if ty.is_file() {
            let name = p
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .ok_or("non UTF-8 source path")?
                .to_owned();
            out.push((name, hash(&fs::read(&p).map_err(|e| e.to_string())?)));
        } else {
            return Err(format!("unsupported source input: {}", p.display()));
        }
    }
    Ok(())
}
fn capture(patch: &Path, tree: &Path) -> Result<Value, String> {
    let mut inputs = vec![];
    files(tree, &tree.join("src"), &mut inputs)?;
    // setup.py and build configuration outside src also affect the module.
    for name in ["setup.py", "setup.cfg", "pyproject.toml", "CMakeLists.txt"] {
        let p = tree.join(name);
        if p.exists() {
            inputs.push((name.into(), hash(&fs::read(p).map_err(|e| e.to_string())?)));
        }
    }
    inputs.sort();
    if inputs.is_empty() {
        return Err("empty source inputs".into());
    }
    let digest = hash(&serde_json::to_vec(&inputs).unwrap());
    let patch_digest = if patch == Path::new("-") {
        Value::Null
    } else {
        json!(hash(&fs::read(patch).map_err(|e| e.to_string())?))
    };
    Ok(
        json!({"format":"narwhal-rhino3dm-source-2", "patch_sha256":patch_digest,
        "effective_snapshot_cpp_sha256": inputs.iter().find(|(p,_)| p == "src/bindings/bnd_narwhal_snapshot.cpp").map(|(_,h)| h),
        "effective_source_sha256":digest, "effective_source_files":inputs}),
    )
}
fn verify(expected: &Value, actual: &Value, patch_only: bool) -> Result<(), String> {
    if expected["format"] != "narwhal-rhino3dm-source-2" {
        return Err("unsupported provenance schema; legacy manifest is not patch evidence".into());
    }
    for key in [
        "patch_sha256",
        "effective_source_sha256",
        "effective_source_files",
        "effective_snapshot_cpp_sha256",
    ] {
        if patch_only && key != "patch_sha256" {
            continue;
        }
        if expected.get(key).is_none() || expected[key] != actual[key] {
            return Err(format!("provenance mismatch: {key}"));
        }
    }
    Ok(())
}
fn run() -> Result<(), String> {
    let a: Vec<_> = std::env::args().collect();
    if a.len() != 5 || !["capture", "rebuild", "verify"].contains(&a[1].as_str()) {
        return Err("usage: snapshot-provenance capture|rebuild|verify PATCH|- TREE RECORD".into());
    }
    let current = capture(Path::new(&a[2]), Path::new(&a[3]))?;
    if a[1] != "capture" {
        let prior: Value = serde_json::from_slice(&fs::read(&a[4]).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        verify(&prior, &current, a[1] == "rebuild")?;
    }
    if a[1] != "verify" {
        fs::write(&a[4], serde_json::to_vec_pretty(&current).unwrap())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registration_and_build_contract() {
        let audit: Value = serde_json::from_str(include_str!("audit.json")).unwrap();
        let publication: Value = serde_json::from_str(include_str!("publication.json")).unwrap();
        for name in [
            "README.md",
            "build_rhino3dm.sh",
            "compare_loaded.sh",
            "mutate.sh",
            "document_snapshot.patch",
            "test_snapshot_abi.cpp",
            "test_snapshot_bounds.cpp",
            "test_snapshot_recovery.rs",
        ] {
            let path = json!(format!("rhino3dm_patches/{name}"));
            assert!(audit["REQUIRED"]["$set"]
                .as_array()
                .unwrap()
                .contains(&path));
            assert!(publication["PATCH_FILES"]["$tuple"]
                .as_array()
                .unwrap()
                .contains(&path));
        }
        let script = include_str!("../../../rhino3dm_patches/build_rhino3dm.sh");
        assert!(!script.contains("PATCH=\"$OUT/tree/"));
        assert!(script.contains("narwhal-rhino3dm-build-2"));
        assert!(script.contains("source-provenance.json"));
    }
    #[test]
    fn tampering() {
        let root = std::env::temp_dir().join(format!("snapshot-provenance-{}", std::process::id()));
        fs::create_dir_all(root.join("src")).unwrap();
        let patch = root.join("input.patch");
        fs::write(&patch, b"patch").unwrap();
        fs::create_dir_all(root.join("src/bindings")).unwrap();
        fs::write(
            root.join("src/bindings/bnd_narwhal_snapshot.cpp"),
            b"snapshot",
        )
        .unwrap();
        fs::write(root.join("src/a.cpp"), b"pristine").unwrap();
        let original = capture(&patch, &root).unwrap();
        assert_ne!(
            original["patch_sha256"],
            original["effective_source_sha256"]
        );
        assert!(verify(&original, &original, false).is_ok());
        assert_eq!(original["effective_snapshot_cpp_sha256"], hash(b"snapshot"));
        let stock = capture(Path::new("-"), &root).unwrap();
        assert!(stock["patch_sha256"].is_null());
        assert!(verify(&original, &stock, true).is_err());
        fs::write(root.join("setup.py"), b"new setup input").unwrap();
        assert!(verify(&original, &capture(&patch, &root).unwrap(), false).is_err());
        fs::remove_file(root.join("setup.py")).unwrap();
        let mut forged = original.clone();
        forged["effective_source_sha256"] = json!("forged");
        assert!(verify(&forged, &original, false).is_err());
        fs::write(root.join("src/a.cpp"), b"mutant").unwrap();
        let changed = capture(&patch, &root).unwrap();
        assert!(verify(&original, &changed, false).is_err());
        assert!(verify(&original, &changed, true).is_ok());
        fs::write(&patch, b"tampered patch").unwrap();
        assert!(verify(&original, &capture(&patch, &root).unwrap(), true).is_err());
        let mut legacy = original.clone();
        legacy["format"] = json!("narwhal-rhino3dm-build-1");
        assert!(verify(&legacy, &original, true).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
