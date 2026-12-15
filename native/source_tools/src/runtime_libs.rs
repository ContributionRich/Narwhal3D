//! Packaged C/C++ runtime libraries for the Linux release (owner rule
//! 2026-12-14: external libraries must always be packaged).
//!
//! Blender's official build, the OCCT wheel and every Rust binary need
//! libstdc++/libgcc_s/libatomic/zlib/expat/libuuid/ncurses from the host. The
//! release instead ships the unmodified conda-forge binaries pinned in
//! [`LOCK_RELATIVE`] (archive SHA-256 *and* per-library SHA-256), built against a
//! glibc 2.17 sysroot, so they stay under the 2.35 host-glibc ceiling.
//!
//! `runtime-libs fetch --output DIR` downloads (or reuses the verified cache),
//! extracts only the locked members and stages them by soname. The C++ pair
//! lands in `cxx/` so the welcome supervisor can drop it when the host's
//! libstdc++ is newer (graphics drivers may need the newer one).
use crate::fetch_locked::{default_cache_dir, fetch_artifact, sha256_file, Artifact};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

pub type R<T> = Result<T, String>;
pub const LOCK_RELATIVE: &str = "packaging/linux-runtime-libs.lock.json";
pub const NOTICE_RELATIVE: &str = "licenses/Runtime-Libraries-NOTICE.txt";
pub const CXX_SUBDIR: &str = "cxx";
const URL_PREFIX: &str = "https://conda.anaconda.org/conda-forge/linux-64/";
/// The AppImage's host-glibc ceiling (Ubuntu 22.04).
pub const MAX_GLIBC: (u32, u32) = (2, 35);

#[derive(Debug, Clone, PartialEq)]
pub struct LibFile {
    pub member: String,
    pub stage: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Package {
    pub artifact: Artifact,
    pub files: Vec<LibFile>,
}

fn hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn stage_ok(stage: &str) -> bool {
    let name = stage.strip_prefix("cxx/").unwrap_or(stage);
    !name.is_empty()
        && !name.contains('/')
        && name.starts_with("lib")
        && name.contains(".so.")
        && name != "."
        && name != ".."
}

pub fn parse_lock(text: &str) -> R<Vec<Package>> {
    let data: Value = serde_json::from_str(text).map_err(|e| format!("runtime-libs lock: {e}"))?;
    if data["schema"] != json!(1) || data["platform"] != json!("linux-x86_64") {
        return Err("runtime-libs lock must be schema 1 for linux-x86_64".into());
    }
    if data["notice"] != json!(NOTICE_RELATIVE) {
        return Err(format!("runtime-libs lock must name {NOTICE_RELATIVE}"));
    }
    let packages = data["packages"]
        .as_array()
        .filter(|p| !p.is_empty())
        .ok_or("runtime-libs lock has no packages")?;
    let mut out = Vec::new();
    let mut staged = BTreeSet::new();
    for p in packages {
        let s = |k: &str| p[k].as_str().unwrap_or("").to_string();
        let (id, filename, url, sha) = (s("id"), s("filename"), s("url"), s("sha256"));
        if id.is_empty()
            || !filename.ends_with(".conda")
            || filename.contains('/')
            || url != format!("{URL_PREFIX}{filename}")
            || !hex64(&sha)
            || s("version").is_empty()
            || !filename.contains(&s("version"))
            || s("license").is_empty()
        {
            return Err(format!(
                "runtime-libs package {id:?} is not a pinned conda-forge artifact"
            ));
        }
        let mut files = Vec::new();
        for f in p["files"].as_array().ok_or("package without files")? {
            let file = LibFile {
                member: f["member"].as_str().unwrap_or("").into(),
                stage: f["stage"].as_str().unwrap_or("").into(),
                sha256: f["sha256"].as_str().unwrap_or("").into(),
            };
            if !file.member.starts_with("lib/")
                || file.member.contains("..")
                || !stage_ok(&file.stage)
                || !hex64(&file.sha256)
                || !staged.insert(file.stage.clone())
            {
                return Err(format!("runtime-libs package {id}: invalid file entry {f}"));
            }
            files.push(file);
        }
        if files.is_empty() {
            return Err(format!("runtime-libs package {id} stages nothing"));
        }
        out.push(Package {
            artifact: Artifact {
                id,
                kind: "conda".into(),
                version: s("version"),
                filename,
                url,
                sha256: sha,
                executable: false,
                allowed_redirect_hosts: vec![],
                archive_root: None,
            },
            files,
        });
    }
    Ok(out)
}

pub fn load_lock(root: &Path) -> R<Vec<Package>> {
    let path = root.join(LOCK_RELATIVE);
    parse_lock(&fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?)
}

/// Highest `GLIBC_2.N` version string referenced in an ELF image.
pub fn max_glibc(bytes: &[u8]) -> Option<(u32, u32)> {
    let needle = b"GLIBC_2.";
    let mut best = None;
    let mut i = 0;
    while i + needle.len() < bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let digits: String = bytes[i + needle.len()..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .map(|b| *b as char)
                .collect();
            if let Ok(minor) = digits.parse::<u32>() {
                best = best.max(Some((2, minor)));
            }
            i += needle.len();
        } else {
            i += 1;
        }
    }
    best
}

fn tar_text(raw: &[u8]) -> String {
    let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).into_owned()
}

fn tar_size(raw: &[u8]) -> R<usize> {
    let text = tar_text(raw);
    usize::from_str_radix(text.trim(), 8).map_err(|_| format!("bad tar size {text:?}"))
}

/// Regular-file members of an uncompressed tar stream whose names are wanted.
pub fn tar_members(tar: &[u8], wanted: &BTreeSet<String>) -> R<BTreeMap<String, Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut at = 0;
    let mut long_name: Option<String> = None;
    while at + 512 <= tar.len() {
        let header = &tar[at..at + 512];
        if header.iter().all(|b| *b == 0) {
            break;
        }
        let size = tar_size(&header[124..136])?;
        let kind = header[156];
        let data_start = at + 512;
        let data = tar
            .get(data_start..data_start + size)
            .ok_or("truncated tar member")?;
        let prefix = tar_text(&header[345..500]);
        let base = tar_text(&header[0..100]);
        let name = long_name.take().unwrap_or(if prefix.is_empty() {
            base
        } else {
            format!("{prefix}/{base}")
        });
        match kind {
            b'x' => {
                for record in String::from_utf8_lossy(data).lines() {
                    if let Some((_, kv)) = record.split_once(' ') {
                        if let Some(path) = kv.strip_prefix("path=") {
                            long_name = Some(path.to_string());
                        }
                    }
                }
            }
            b'L' => long_name = Some(tar_text(data)),
            b'0' | 0 if wanted.contains(&name) && out.contains_key(&name) => {
                return Err(format!("duplicate tar member {name}"));
            }
            b'0' | 0 if wanted.contains(&name) => {
                out.insert(name, data.to_vec());
            }
            _ => {}
        }
        at = data_start + size.div_ceil(512) * 512;
    }
    Ok(out)
}

/// Extracts the wanted members from a `.conda` package (zip holding
/// `pkg-*.tar.zst`).
pub fn conda_members(conda: &Path, wanted: &BTreeSet<String>) -> R<BTreeMap<String, Vec<u8>>> {
    let file = fs::File::open(conda).map_err(|e| format!("{}: {e}", conda.display()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("{}: {e}", conda.display()))?;
    let name = zip
        .file_names()
        .find(|n| n.starts_with("pkg-") && n.ends_with(".tar.zst") && !n.contains('/'))
        .map(str::to_owned)
        .ok_or_else(|| format!("{} has no pkg-*.tar.zst", conda.display()))?;
    let mut compressed = Vec::new();
    zip.by_name(&name)
        .map_err(|e| e.to_string())?
        .read_to_end(&mut compressed)
        .map_err(|e| e.to_string())?;
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(compressed.as_slice())
        .map_err(|e| format!("{name}: {e}"))?;
    let mut tar = Vec::new();
    decoder
        .read_to_end(&mut tar)
        .map_err(|e| format!("{name}: {e}"))?;
    tar_members(&tar, wanted)
}

/// Admits one staged library: exact locked hash and the host-glibc ceiling.
pub fn admit(file: &LibFile, bytes: &[u8]) -> R<()> {
    let actual = sha256_bytes(bytes);
    if actual != file.sha256 {
        return Err(format!(
            "{} has SHA-256 {actual}, locked {}",
            file.stage, file.sha256
        ));
    }
    if let Some(v) = max_glibc(bytes) {
        if v > MAX_GLIBC {
            return Err(format!(
                "{} needs GLIBC {}.{}, above the {}.{} ceiling",
                file.stage, v.0, v.1, MAX_GLIBC.0, MAX_GLIBC.1
            ));
        }
    }
    Ok(())
}

fn sha256_bytes(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Downloads/extracts/admits the locked set into a new directory `output`.
pub fn fetch(root: &Path, cache: &Path, output: &Path, offline: bool) -> R<Value> {
    let packages = load_lock(root)?;
    if fs::symlink_metadata(output).is_ok() {
        return Err(format!("output already exists: {}", output.display()));
    }
    let mut staged = Vec::new();
    let mut members = Vec::new();
    for package in &packages {
        let archive = fetch_artifact(&package.artifact, cache, offline)?;
        let wanted: BTreeSet<String> = package.files.iter().map(|f| f.member.clone()).collect();
        let mut found = conda_members(&archive, &wanted)?;
        for file in &package.files {
            let bytes = found
                .remove(&file.member)
                .ok_or_else(|| format!("{} lacks {}", package.artifact.filename, file.member))?;
            admit(file, &bytes)?;
            members.push((file.stage.clone(), bytes));
        }
    }
    fs::create_dir_all(output.join(CXX_SUBDIR)).map_err(|e| e.to_string())?;
    for (stage, bytes) in members {
        let path = output.join(&stage);
        fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
        staged.push(stage);
    }
    Ok(json!({"directory": output.to_string_lossy(), "staged": staged}))
}

/// Verifies a staged directory holds exactly the locked libraries.
pub fn verify_dir(root: &Path, dir: &Path) -> R<Value> {
    let packages = load_lock(root)?;
    let mut expected = BTreeMap::new();
    for package in &packages {
        for file in &package.files {
            expected.insert(file.stage.clone(), file.clone());
        }
    }
    let mut actual = BTreeSet::new();
    for entry in walk(dir, dir)? {
        actual.insert(entry);
    }
    let wanted: BTreeSet<String> = expected.keys().cloned().collect();
    if actual != wanted {
        return Err(format!(
            "runtime libraries differ from the lock: missing {:?}, extra {:?}",
            wanted.difference(&actual).collect::<Vec<_>>(),
            actual.difference(&wanted).collect::<Vec<_>>()
        ));
    }
    let mut records = BTreeMap::new();
    for (stage, file) in &expected {
        let path = dir.join(stage);
        let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        admit(file, &bytes)?;
        records.insert(stage.clone(), json!(sha256_file(&path)?));
    }
    Ok(json!({"lock": LOCK_RELATIVE, "files": records}))
}

fn walk(base: &Path, dir: &Path) -> R<Vec<String>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        let path = entry.path();
        if kind.is_symlink() {
            return Err(format!("runtime library is a symlink: {}", path.display()));
        } else if kind.is_dir() {
            out.extend(walk(base, &path)?);
        } else {
            out.push(
                path.strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    Ok(out)
}

pub const USAGE: &str = "usage: narwhal-source-tools runtime-libs fetch --output DIR [--cache DIR] [--offline] [--root DIR]\n       narwhal-source-tools runtime-libs verify DIR [--root DIR]";

fn cli(args: &[String]) -> R<()> {
    let mut root = crate::pure_gate::project_root();
    let (mut output, mut cache, mut offline, mut positional) = (None, None, false, None);
    let command = args.first().ok_or(USAGE)?.as_str();
    let mut i = 1;
    while i < args.len() {
        let next = |i: &mut usize| -> R<PathBuf> {
            *i += 1;
            args.get(*i)
                .map(PathBuf::from)
                .ok_or_else(|| USAGE.to_string())
        };
        match args[i].as_str() {
            "--output" => output = Some(next(&mut i)?),
            "--cache" => cache = Some(next(&mut i)?),
            "--root" => root = next(&mut i)?,
            "--offline" => offline = true,
            x if !x.starts_with("--") && positional.is_none() => {
                positional = Some(PathBuf::from(x))
            }
            _ => return Err(USAGE.into()),
        }
        i += 1;
    }
    let report = match command {
        "fetch" => fetch(
            &root,
            &cache.map_or_else(|| default_cache_dir().map(|c| c.join("runtime-libs")), Ok)?,
            &output.ok_or(USAGE)?,
            offline,
        )?,
        "verify" => verify_dir(&root, &positional.ok_or(USAGE)?)?,
        _ => return Err(USAGE.into()),
    };
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
    Ok(())
}

pub fn main(args: &[String]) -> i32 {
    match cli(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("runtime-libs: error: {e}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tar_entry(name: &str, data: &[u8]) -> Vec<u8> {
        let mut h = vec![0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        let size = format!("{:011o}\0", data.len());
        h[124..136].copy_from_slice(size.as_bytes());
        h[156] = b'0';
        let mut out = h;
        out.extend_from_slice(data);
        out.resize(out.len().div_ceil(512) * 512, 0);
        out
    }

    #[test]
    fn the_committed_lock_parses_and_stages_the_cxx_pair_apart() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let packages = load_lock(&root).unwrap();
        let stages: BTreeSet<_> = packages
            .iter()
            .flat_map(|p| p.files.iter().map(|f| f.stage.as_str()))
            .collect();
        for need in [
            "cxx/libstdc++.so.6",
            "cxx/libgcc_s.so.1",
            "libatomic.so.1",
            "libz.so.1",
            "libexpat.so.1",
            "libuuid.so.1",
            "libncursesw.so.6",
            "libtinfo.so.6",
            "libpanelw.so.6",
        ] {
            assert!(stages.contains(need), "{need}");
        }
        assert!(root.join(NOTICE_RELATIVE).is_file());
    }

    #[test]
    fn lock_refuses_unpinned_or_escaping_entries() {
        let good = r#"{"schema":1,"platform":"linux-x86_64","notice":"licenses/Runtime-Libraries-NOTICE.txt","packages":[{"id":"z","version":"1.3","filename":"libz-1.3-h.conda","url":"https://conda.anaconda.org/conda-forge/linux-64/libz-1.3-h.conda","sha256":"AAAA","license":"Zlib","files":[{"member":"lib/libz.so.1.3","stage":"libz.so.1","sha256":"AAAA"}]}]}"#
            .replace("AAAA", &"a".repeat(64));
        parse_lock(&good).unwrap();
        for bad in [
            good.replace("https://conda.anaconda.org", "https://evil.example"),
            good.replacen(&"a".repeat(64), "x", 1),
            good.replace("\"stage\":\"libz.so.1\"", "\"stage\":\"../libz.so.1\""),
            good.replace(
                &format!("\"sha256\":\"{}\"}}]", "a".repeat(64)),
                "\"sha256\":\"x\"}]",
            ),
        ] {
            assert!(parse_lock(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn glibc_ceiling_and_hash_admission() {
        let mut bytes = b"\x7fELF....GLIBC_2.17\0GLIBC_2.14\0".to_vec();
        let file = |b: &[u8]| LibFile {
            member: "lib/x".into(),
            stage: "libx.so.1".into(),
            sha256: sha256_bytes(b),
        };
        admit(&file(&bytes), &bytes).unwrap();
        assert!(admit(&file(b"other"), &bytes).is_err());
        bytes.extend_from_slice(b"GLIBC_2.38\0");
        let err = admit(&file(&bytes), &bytes).unwrap_err();
        assert!(err.contains("2.38"), "{err}");
    }

    #[test]
    fn tar_reader_extracts_only_wanted_regular_members() {
        let mut tar = tar_entry("lib/libz.so.1.3.2", b"zlib");
        tar.extend(tar_entry("lib/other", b"x"));
        tar.extend(vec![0u8; 1024]);
        let wanted = BTreeSet::from(["lib/libz.so.1.3.2".to_string()]);
        let got = tar_members(&tar, &wanted).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got["lib/libz.so.1.3.2"], b"zlib");
    }

    #[test]
    fn verify_dir_rejects_missing_extra_and_tampered_libraries() {
        let base = std::env::temp_dir().join(format!("nw-rtlibs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (root, dir) = (base.join("root"), base.join("lib"));
        fs::create_dir_all(root.join("packaging")).unwrap();
        fs::create_dir_all(dir.join(CXX_SUBDIR)).unwrap();
        let lib = b"\x7fELF GLIBC_2.17\0".to_vec();
        let lock = format!(
            r#"{{"schema":1,"platform":"linux-x86_64","notice":"{NOTICE_RELATIVE}","packages":[{{"id":"z","version":"1.3","filename":"libz-1.3-h.conda","url":"{URL_PREFIX}libz-1.3-h.conda","sha256":"{}","license":"Zlib","files":[{{"member":"lib/libz.so.1.3","stage":"cxx/libz.so.1","sha256":"{}"}}]}}]}}"#,
            "a".repeat(64),
            sha256_bytes(&lib)
        );
        fs::write(root.join(LOCK_RELATIVE), lock).unwrap();
        assert!(verify_dir(&root, &dir).unwrap_err().contains("missing"));
        fs::write(dir.join("cxx/libz.so.1"), &lib).unwrap();
        verify_dir(&root, &dir).unwrap();
        fs::write(dir.join("libextra.so.1"), b"x").unwrap();
        assert!(verify_dir(&root, &dir)
            .unwrap_err()
            .contains("libextra.so.1"));
        fs::remove_file(dir.join("libextra.so.1")).unwrap();
        fs::write(dir.join("cxx/libz.so.1"), b"tampered").unwrap();
        assert!(verify_dir(&root, &dir).unwrap_err().contains("SHA-256"));
        fs::remove_dir_all(&base).unwrap();
    }
}
