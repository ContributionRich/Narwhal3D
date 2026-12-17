// SPDX-License-Identifier: GPL-3.0-or-later
//! Build and verify reproducible Linux/Windows Narwhal document-core artifacts
//! and their source binding.

use regex::{bytes::Regex as BytesRegex, Regex};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

pub const MANIFEST_NAME: &str = "document-core-manifest.json";
pub const COMPONENT: &str = "narwhal-document-core";
pub const COMPONENT_VERSION: &str = "1.0.0";
pub const PROTOCOL: &str = "narwhal-document-core 1";
pub const RUST_TOOLCHAIN: &str = "1.95.0";
pub const LINUX_IMAGE: &str = "quay.io/pypa/manylinux_2_28_x86_64@sha256:1e7b8460ad8fb3fb0fbe1cd818845159ac896b4fd17452d56e892c291f3b97a8";
pub const MAX_GLIBC: (u32, u32) = (2, 28);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlatformSpec {
    pub name: &'static str,
    pub target: &'static str,
    pub filename: &'static str,
}

pub const PLATFORMS: [PlatformSpec; 2] = [
    PlatformSpec {
        name: "linux-x86_64",
        target: "x86_64-unknown-linux-gnu",
        filename: "narwhal-document-core",
    },
    PlatformSpec {
        name: "windows-x86_64",
        target: "x86_64-pc-windows-gnu",
        filename: "narwhal-document-core.exe",
    },
];

pub const LINUX_DEPENDENCIES: [&str; 2] = ["libc.so.6", "libpthread.so.0"];
pub const WINDOWS_IMPORTS: [&str; 4] = [
    "api-ms-win-core-synch-l1-2-0.dll",
    "kernel32.dll",
    "msvcrt.dll",
    "ntdll.dll",
];
const SOURCE_EXCLUDED_TOP_LEVEL: [&str; 2] = [".git", "target"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFileRecord {
    pub path: String,
    pub sha256: String,
}

pub fn source_records_to_value(records: &[SourceFileRecord]) -> Value {
    Value::Array(
        records
            .iter()
            .map(|r| json!({"path": r.path, "sha256": r.sha256}))
            .collect(),
    )
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(parent: &Path, prefix: &str) -> Result<Self, String> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let pid = std::process::id();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for attempt in 0..64u64 {
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!("{prefix}{pid}-{now}-{seq}-{attempt}"));
            match fs::create_dir(&candidate) {
                Ok(()) => return Ok(Self(candidate)),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => {
                    return Err(format!(
                        "cannot create temporary directory {}: {err}",
                        candidate.display()
                    ))
                }
            }
        }
        Err(format!(
            "cannot allocate unique temporary directory under {}",
            parent.display()
        ))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn platform_spec(name: &str) -> Option<PlatformSpec> {
    PLATFORMS.iter().copied().find(|spec| spec.name == name)
}

pub fn crate_dir(repo_root: &Path) -> PathBuf {
    repo_root.join("native").join("document_core")
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        fs::File::open(path).map_err(|e| format!("cannot hash {}: {e}", path.display()))?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|e| format!("cannot hash {}: {e}", path.display()))?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

pub fn require_regular_file(path: &Path, description: &str) -> Result<fs::Metadata, String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|e| format!("missing {description}: {}: {e}", path.display()))?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err(format!(
            "missing or unsafe {description}: {}",
            path.display()
        ));
    }
    Ok(metadata)
}

fn posix_relative(root: &Path, path: &Path) -> Result<String, String> {
    let rel = path
        .strip_prefix(root)
        .map_err(|e| format!("path {} outside {}: {e}", path.display(), root.display()))?;
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => {
                let text = part
                    .to_str()
                    .ok_or_else(|| format!("non-UTF-8 path component in {}", path.display()))?;
                parts.push(text);
            }
            Component::CurDir => {}
            _ => {
                return Err(format!("unsafe relative path: {}", path.display()));
            }
        }
    }
    Ok(parts.join("/"))
}

fn collect_source_paths(
    crate_root: &Path,
    current: &Path,
    depth: usize,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    let entries =
        fs::read_dir(current).map_err(|e| format!("cannot read {}: {e}", current.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", current.display()))?;
        let path = entry.path();
        let file_name = entry.file_name();
        if depth == 0 {
            if let Some(name) = file_name.to_str() {
                if SOURCE_EXCLUDED_TOP_LEVEL.contains(&name) {
                    continue;
                }
            }
        }
        let rel = posix_relative(crate_root, &path)?;
        let metadata = fs::symlink_metadata(&path)
            .map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
        if metadata.file_type().is_symlink() {
            return Err(format!("symlink is not a permitted crate source: {rel}"));
        }
        if metadata.file_type().is_dir() {
            collect_source_paths(crate_root, &path, depth + 1, out)?;
        } else if metadata.file_type().is_file() {
            out.push((rel, path));
        } else {
            return Err(format!(
                "missing or unsafe document-core source file: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

pub fn source_inventory(crate_root: &Path) -> Result<Vec<SourceFileRecord>, String> {
    let metadata = fs::symlink_metadata(crate_root).map_err(|_| {
        format!(
            "missing or unsafe document-core crate: {}",
            crate_root.display()
        )
    })?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
        return Err(format!(
            "missing or unsafe document-core crate: {}",
            crate_root.display()
        ));
    }
    let mut paths = Vec::new();
    collect_source_paths(crate_root, crate_root, 0, &mut paths)?;
    if paths.is_empty() {
        return Err("document-core source inventory is empty".into());
    }
    paths.sort_by(|a, b| a.0.cmp(&b.0));
    let mut records = Vec::with_capacity(paths.len());
    for (rel, path) in paths {
        let digest = sha256_file(&path)?;
        records.push(SourceFileRecord {
            path: rel,
            sha256: digest,
        });
    }
    Ok(records)
}

pub fn source_aggregate(records: &[SourceFileRecord]) -> String {
    let mut digest = Sha256::new();
    for record in records {
        digest.update(record.path.as_bytes());
        digest.update(b"\0");
        digest.update(record.sha256.as_bytes());
        digest.update(b"\n");
    }
    format!("{:x}", digest.finalize())
}

pub fn source_aggregate_for_crate(crate_root: &Path) -> Result<String, String> {
    let records = source_inventory(crate_root)?;
    Ok(source_aggregate(&records))
}

fn read_source(crate_root: &Path, relative: &str) -> Result<String, String> {
    let path = crate_root.join(relative);
    require_regular_file(&path, &format!("crate source {relative}"))?;
    fs::read_to_string(&path).map_err(|e| format!("cannot read crate source {relative}: {e}"))
}

pub fn verify_crate_contract(crate_root: &Path) -> Result<(), String> {
    let cargo_toml = read_source(crate_root, "Cargo.toml")?;
    let cargo_lock = read_source(crate_root, "Cargo.lock")?;
    let toolchain = read_source(crate_root, "rust-toolchain.toml")?;
    let config = read_source(crate_root, ".cargo/config.toml")?;
    let library = read_source(crate_root, "src/lib.rs")?;

    let dep_re =
        Regex::new(r"(?m)^\s*\[(?:[^\]\n.]+\.)?(?:build-|dev-)?dependencies(?:\.[^\]\n]+)?\]\s*$")
            .map_err(|e| format!("invalid dependency regex: {e}"))?;
    if dep_re.is_match(&cargo_toml) {
        return Err("document-core Cargo.toml must remain dependency-free".into());
    }
    if cargo_lock.matches("[[package]]").count() != 1 {
        return Err("document-core Cargo.lock must contain exactly the root package".into());
    }
    let name_line = format!("name = \"{COMPONENT}\"");
    if !cargo_lock.contains(&name_line) {
        return Err("document-core Cargo.lock does not name the root package".into());
    }
    if !cargo_toml.contains(&name_line) {
        return Err("document-core Cargo.toml component name differs".into());
    }
    if !cargo_toml.contains(&format!("version = \"{COMPONENT_VERSION}\"")) {
        return Err("document-core Cargo.toml version differs".into());
    }
    if !cargo_toml.contains("rust-version = \"1.95\"") {
        return Err("document-core minimum Rust version is not pinned to 1.95".into());
    }
    if !toolchain.contains(&format!("channel = \"{RUST_TOOLCHAIN}\"")) {
        return Err("document-core Rust toolchain is not pinned to 1.95.0".into());
    }
    for spec in PLATFORMS {
        if !toolchain.contains(&format!("\"{}\"", spec.target)) {
            return Err(format!("toolchain does not pin target {}", spec.target));
        }
    }
    if !config.contains("--build-id=none") || !config.contains("--no-insert-timestamp") {
        return Err("document-core deterministic linker flags are absent".into());
    }
    if !library.contains(&format!(
        "pub const PROTOCOL_VERSION: &str = \"{PROTOCOL}\";"
    )) {
        return Err("document-core source does not declare the required protocol".into());
    }
    Ok(())
}

fn default_tool_path() -> &'static str {
    #[cfg(windows)]
    {
        ""
    }
    #[cfg(not(windows))]
    {
        "/bin:/usr/bin"
    }
}

fn run_tool(program: &str, args: &[&str], description: &str) -> Result<Output, String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    #[cfg(not(windows))]
    {
        cmd.env_clear();
        cmd.env("LC_ALL", "C");
        cmd.env("PATH", default_tool_path());
        cmd.env("TZ", "UTC");
    }
    #[cfg(windows)]
    {
        let _ = default_tool_path();
        cmd.env("LC_ALL", "C");
        cmd.env("TZ", "UTC");
    }
    let output = cmd
        .output()
        .map_err(|e| format!("cannot {description}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cannot {description}: exited with status {}",
            output.status
        ));
    }
    Ok(output)
}

fn decoded_output(output: &Output) -> String {
    let mut combined = Vec::with_capacity(output.stdout.len() + output.stderr.len());
    combined.extend_from_slice(&output.stdout);
    combined.extend_from_slice(&output.stderr);
    String::from_utf8_lossy(&combined).into_owned()
}

pub fn parse_elf_header(header: &str) -> Result<(), String> {
    let class_re = Regex::new(r"Class:\s+ELF64").map_err(|e| e.to_string())?;
    let type_re = Regex::new(r"Type:\s+DYN").map_err(|e| e.to_string())?;
    let machine_re =
        Regex::new(r"Machine:\s+Advanced Micro Devices X86-64").map_err(|e| e.to_string())?;
    if !class_re.is_match(header) {
        return Err("Linux document core is not ELF64".into());
    }
    if !type_re.is_match(header) {
        return Err("Linux document core is not a position-independent executable".into());
    }
    if !machine_re.is_match(header) {
        return Err("Linux document core is not x86-64".into());
    }
    Ok(())
}

pub fn parse_elf_dependencies(text: &str) -> Result<Vec<String>, String> {
    let needed_re =
        Regex::new(r"\(NEEDED\).*Shared library: \[([^\]]+)\]").map_err(|e| e.to_string())?;
    let mut deps: Vec<String> = needed_re
        .captures_iter(text)
        .filter_map(|cap| cap.get(1).map(|m| m.as_str().to_owned()))
        .collect();
    deps.sort();
    Ok(deps)
}

pub fn check_elf_dependencies(dependencies: &[String]) -> Result<(), String> {
    let mut forbidden: Vec<&str> = dependencies
        .iter()
        .map(String::as_str)
        .filter(|dep| *dep == "libgcc_s.so.1" || *dep == "libstdc++.so.6")
        .collect();
    forbidden.sort();
    forbidden.dedup();
    if !forbidden.is_empty() {
        return Err(format!(
            "Linux document core dynamically links forbidden runtime libraries: {forbidden:?}"
        ));
    }
    let expected: Vec<String> = LINUX_DEPENDENCIES.iter().map(|s| (*s).to_owned()).collect();
    if dependencies != expected.as_slice() {
        return Err(format!(
            "unexpected Linux document-core dependencies: {dependencies:?}"
        ));
    }
    Ok(())
}

pub fn parse_elf_max_glibc(text: &str) -> Result<(u32, u32), String> {
    let glibc_re = Regex::new(r"GLIBC_(\d+)\.(\d+)").map_err(|e| e.to_string())?;
    let mut maximum: Option<(u32, u32)> = None;
    for cap in glibc_re.captures_iter(text) {
        let major_str = cap.get(1).map(|m| m.as_str()).unwrap_or("");
        let minor_str = cap.get(2).map(|m| m.as_str()).unwrap_or("");
        let major: u32 = major_str
            .parse()
            .map_err(|_| format!("invalid GLIBC major version: {major_str}"))?;
        let minor: u32 = minor_str
            .parse()
            .map_err(|_| format!("invalid GLIBC minor version: {minor_str}"))?;
        let ver = (major, minor);
        maximum = Some(match maximum {
            Some(prev) if prev >= ver => prev,
            _ => ver,
        });
    }
    let maximum = maximum
        .ok_or_else(|| "Linux document core has no measurable GLIBC requirement".to_string())?;
    if maximum > MAX_GLIBC {
        return Err(format!(
            "Linux document core requires GLIBC_{}.{}, above GLIBC_{}.{}",
            maximum.0, maximum.1, MAX_GLIBC.0, MAX_GLIBC.1
        ));
    }
    Ok(maximum)
}

pub fn check_no_elf_build_id(notes: &str) -> Result<(), String> {
    let build_id_re = Regex::new(r"(?:GNU_BUILD_ID|Build ID:)").map_err(|e| e.to_string())?;
    if build_id_re.is_match(notes) {
        return Err("Linux document core contains a forbidden linker build ID".into());
    }
    Ok(())
}

pub fn elf_dependencies(path: &Path) -> Result<Vec<String>, String> {
    let p = path.to_string_lossy();
    let text = decoded_output(&run_tool(
        "readelf",
        &["-d", &p],
        "inspect ELF dependencies",
    )?);
    parse_elf_dependencies(&text)
}

pub fn elf_max_glibc(path: &Path) -> Result<(u32, u32), String> {
    let p = path.to_string_lossy();
    let text = decoded_output(&run_tool(
        "readelf",
        &["--version-info", &p],
        "inspect ELF symbol versions",
    )?);
    parse_elf_max_glibc(&text)
}

pub fn verify_no_elf_build_id(path: &Path) -> Result<(), String> {
    let p = path.to_string_lossy();
    let text = decoded_output(&run_tool("readelf", &["--notes", &p], "inspect ELF notes")?);
    check_no_elf_build_id(&text)
}

pub fn execute_protocol(path: &Path) -> Result<(), String> {
    let program = path.to_string_lossy();
    let output = run_tool(
        &program,
        &["--version"],
        "execute Linux document-core protocol",
    )?;
    let expected = format!("{PROTOCOL}\n");
    if output.stdout != expected.as_bytes() || !output.stderr.is_empty() {
        return Err(
            "Linux document-core --version output differs from the exact required protocol".into(),
        );
    }
    Ok(())
}

fn fixture_files() -> BTreeMap<&'static str, &'static [u8]> {
    let mut map = BTreeMap::new();
    map.insert("assets/note.txt", &b"document-core artifact smoke\n"[..]);
    map.insert(
        "document.3dm",
        &b"deterministic document payload\x00\x01"[..],
    );
    map.insert(
        "manifest.json",
        &b"{\"format\":\"smoke\",\"version\":1}\n"[..],
    );
    map.insert(
        "masters/12345678-1234-abcd-9876-0123456789ab.brep",
        &b"exact master payload\n"[..],
    );
    map
}

fn collect_regular_files_relative(
    root: &Path,
    current: &Path,
    out: &mut BTreeSet<String>,
) -> Result<(), String> {
    let entries =
        fs::read_dir(current).map_err(|e| format!("cannot read {}: {e}", current.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", current.display()))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
        if meta.file_type().is_dir() {
            collect_regular_files_relative(root, &path, out)?;
        } else if meta.file_type().is_file() {
            out.insert(posix_relative(root, &path)?);
        }
    }
    Ok(())
}

pub fn execute_container_smoke(path: &Path) -> Result<(), String> {
    let temp = TempDirGuard::new(&std::env::temp_dir(), "document-core-verify-")?;
    let staging = temp.path().join("staging");
    let expected = fixture_files();
    for (relative, payload) in &expected {
        let destination = staging.join(relative);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        fs::write(&destination, payload)
            .map_err(|e| format!("cannot write {}: {e}", destination.display()))?;
    }

    let archive = temp.path().join("smoke.narwhal");
    let unpacked = temp.path().join("unpacked");
    let program = path.to_string_lossy();
    let staging_str = staging.to_string_lossy();
    let archive_str = archive.to_string_lossy();
    let unpacked_str = unpacked.to_string_lossy();

    run_tool(
        &program,
        &["pack", &staging_str, &archive_str],
        "run document-core pack smoke",
    )?;
    let inspected = run_tool(
        &program,
        &["inspect", &archive_str],
        "run document-core inspect smoke",
    )?;
    let stdout_text = String::from_utf8(inspected.stdout)
        .map_err(|_| "Linux document-core inspect smoke output is not UTF-8".to_string())?;
    let actual_lines: Vec<&str> = stdout_text.lines().collect();
    let mut expected_lines = Vec::with_capacity(expected.len());
    for (relative, payload) in &expected {
        let digest = format!("{:x}", Sha256::digest(payload));
        expected_lines.push(format!("{digest}\t{}\t{relative}", payload.len()));
    }
    let expected_refs: Vec<&str> = expected_lines.iter().map(String::as_str).collect();
    if actual_lines != expected_refs || !inspected.stderr.is_empty() {
        return Err("Linux document-core inspect smoke output differs".into());
    }

    run_tool(
        &program,
        &["unpack", &archive_str, &unpacked_str],
        "run document-core unpack smoke",
    )?;
    let mut actual_paths = BTreeSet::new();
    collect_regular_files_relative(&unpacked, &unpacked, &mut actual_paths)?;
    let expected_paths: BTreeSet<String> = expected.keys().map(|s| (*s).to_owned()).collect();
    if actual_paths != expected_paths {
        return Err("Linux document-core unpack smoke member set differs".into());
    }
    for (relative, payload) in &expected {
        let actual = fs::read(unpacked.join(relative))
            .map_err(|e| format!("cannot read unpacked {relative}: {e}"))?;
        if actual.as_slice() != *payload {
            return Err(format!("Linux document-core unpack changed {relative}"));
        }
    }
    Ok(())
}

pub fn inspect_linux(path: &Path) -> Result<Value, String> {
    let p = path.to_string_lossy();
    let header = decoded_output(&run_tool("readelf", &["-h", &p], "inspect ELF header")?);
    parse_elf_header(&header)?;
    verify_no_elf_build_id(path)?;
    let dependencies = elf_dependencies(path)?;
    check_elf_dependencies(&dependencies)?;
    let maximum = elf_max_glibc(path)?;
    execute_protocol(path)?;
    execute_container_smoke(path)?;
    Ok(json!({
        "format": "ELF64-x86-64",
        "dependencies": dependencies,
        "max_glibc": format!("{}.{}", maximum.0, maximum.1),
        "build_id": Value::Null,
        "protocol": PROTOCOL,
        "protocol_check": "executed-version-pack-inspect-unpack",
    }))
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Result<u16, String> {
    let end = offset
        .checked_add(2)
        .ok_or_else(|| "Windows document core header offset overflow".to_string())?;
    let slice = bytes
        .get(offset..end)
        .ok_or_else(|| "Windows document core has a truncated header".to_string())?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| "Windows document core header offset overflow".to_string())?;
    let slice = bytes
        .get(offset..end)
        .ok_or_else(|| "Windows document core has a truncated header".to_string())?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

pub fn pe_timestamp(path: &Path) -> Result<u32, String> {
    let data = fs::read(path).map_err(|e| format!("cannot read Windows document core: {e}"))?;
    let file_size = data.len();
    if file_size < 0x40 {
        return Err("Windows document core has a truncated DOS header".into());
    }
    if &data[0..2] != b"MZ" {
        return Err("Windows document core lacks an MZ header".into());
    }
    let pe_offset = read_u32_le(&data, 0x3C)? as usize;
    if pe_offset < 0x40 || pe_offset.checked_add(26).is_none_or(|end| end > file_size) {
        return Err("Windows document core has an invalid PE header offset".into());
    }
    if data.get(pe_offset..pe_offset + 4) != Some(b"PE\0\0".as_slice()) {
        return Err("Windows document core lacks a PE signature".into());
    }
    let coff_start = pe_offset + 4;
    if coff_start.checked_add(20).is_none_or(|end| end > file_size) {
        return Err("Windows document core has a truncated COFF header".into());
    }
    let machine = read_u16_le(&data, coff_start)?;
    let sections = read_u16_le(&data, coff_start + 2)?;
    let timestamp = read_u32_le(&data, coff_start + 4)?;
    let optional_size = read_u16_le(&data, coff_start + 16)? as usize;
    let characteristics = read_u16_le(&data, coff_start + 18)?;

    let optional_start = pe_offset + 24;
    if optional_size < 2
        || optional_start
            .checked_add(optional_size)
            .is_none_or(|end| end > file_size)
    {
        return Err("Windows document core has a truncated optional header".into());
    }
    if data.get(optional_start..optional_start + 2) != Some(b"\x0b\x02".as_slice()) {
        return Err("Windows document core is not PE32+".into());
    }
    if machine != 0x8664 {
        return Err(format!(
            "Windows document core has machine 0x{machine:04x}, expected x86-64"
        ));
    }
    if sections == 0 || (characteristics & 0x0002) == 0 {
        return Err("Windows document core is not marked executable".into());
    }
    Ok(timestamp)
}

pub fn write_synthetic_pe(path: &Path, timestamp: u32) -> Result<(), String> {
    let mut content = vec![0u8; 0x9A];
    content[0..2].copy_from_slice(b"MZ");
    content[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    content[0x80..0x84].copy_from_slice(b"PE\0\0");
    content[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
    content[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
    content[0x88..0x8C].copy_from_slice(&timestamp.to_le_bytes());
    content[0x94..0x96].copy_from_slice(&2u16.to_le_bytes());
    content[0x96..0x98].copy_from_slice(&0x22Eu16.to_le_bytes());
    content[0x98..0x9A].copy_from_slice(b"\x0b\x02");
    fs::write(path, &content).map_err(|e| format!("cannot write synthetic PE: {e}"))
}

pub fn inspect_windows_protocol_bytes(path: &Path) -> Result<(), String> {
    let content = fs::read(path).map_err(|e| format!("cannot read Windows protocol bytes: {e}"))?;
    let required = PROTOCOL.as_bytes();
    let proto_re = BytesRegex::new(r"narwhal-document-core [0-9]+").map_err(|e| e.to_string())?;
    let mut discovered_set: BTreeSet<Vec<u8>> = BTreeSet::new();
    let mut exact_count: usize = 0;
    for matched in proto_re.find_iter(&content) {
        let slice = matched.as_bytes();
        if slice == required {
            exact_count += 1;
        }
        discovered_set.insert(slice.to_vec());
    }
    let discovered: Vec<Vec<u8>> = discovered_set.into_iter().collect();
    if exact_count != 1 || discovered.len() != 1 || discovered[0].as_slice() != required {
        let printable: Vec<String> = discovered
            .iter()
            .map(|item| String::from_utf8_lossy(item).into_owned())
            .collect();
        return Err(format!(
            "Windows document-core protocol bytes differ: {printable:?}, required exactly {PROTOCOL:?}"
        ));
    }
    Ok(())
}

pub fn parse_windows_objdump(text: &str) -> Result<Vec<String>, String> {
    if !text.contains("file format pei-x86-64") || !text.contains("PE32+") {
        return Err("Windows document core is not an x86-64 PE32+ executable".into());
    }
    let exec_re =
        Regex::new(r"(?i)Characteristics\s+0x[0-9a-f]+\s+executable").map_err(|e| e.to_string())?;
    if !exec_re.is_match(text) {
        return Err("Windows document core is not marked executable".into());
    }
    let dll_re = Regex::new(r"DLL Name:\s+(\S+)").map_err(|e| e.to_string())?;
    let mut imports: Vec<String> = dll_re
        .captures_iter(text)
        .filter_map(|cap| cap.get(1).map(|m| m.as_str().to_ascii_lowercase()))
        .collect();
    imports.sort();
    let expected: Vec<String> = WINDOWS_IMPORTS.iter().map(|s| (*s).to_owned()).collect();
    if imports != expected {
        return Err(format!(
            "unexpected Windows document-core imports: {imports:?}"
        ));
    }
    Ok(imports)
}

pub fn inspect_windows_with_objdump(path: &Path, objdump_text: &str) -> Result<Value, String> {
    let imports = parse_windows_objdump(objdump_text)?;
    let timestamp = pe_timestamp(path)?;
    if timestamp != 0 {
        return Err(format!(
            "Windows document core embeds nonzero PE timestamp {timestamp}"
        ));
    }
    inspect_windows_protocol_bytes(path)?;
    Ok(json!({
        "format": "PE32+-x86-64",
        "dependencies": imports,
        "coff_timestamp": timestamp,
        "protocol": PROTOCOL,
        "protocol_check": "inspected-binary-bytes",
    }))
}

pub fn inspect_windows(path: &Path) -> Result<Value, String> {
    let p = path.to_string_lossy();
    let text = decoded_output(&run_tool(
        "x86_64-w64-mingw32-objdump",
        &["-p", &p],
        "inspect Windows PE metadata",
    )?);
    inspect_windows_with_objdump(path, &text)
}

pub fn inspect_artifact(path: &Path, platform_name: &str) -> Result<Value, String> {
    let meta = require_regular_file(path, &format!("{platform_name} document-core artifact"))?;
    let spec = platform_spec(platform_name)
        .ok_or_else(|| format!("unknown document-core platform: {platform_name}"))?;
    let measured = if platform_name == "linux-x86_64" {
        inspect_linux(path)?
    } else {
        inspect_windows(path)?
    };
    let mut record = Map::new();
    record.insert("platform".into(), json!(platform_name));
    record.insert("target".into(), json!(spec.target));
    record.insert(
        "path".into(),
        json!(format!("{platform_name}/{}", spec.filename)),
    );
    record.insert("size".into(), json!(meta.len()));
    record.insert("sha256".into(), json!(sha256_file(path)?));
    if let Value::Object(fields) = measured {
        for (k, v) in fields {
            record.insert(k, v);
        }
    }
    Ok(Value::Object(record))
}

fn load_manifest(path: &Path) -> Result<Map<String, Value>, String> {
    require_regular_file(path, "document-core manifest")?;
    let text =
        fs::read_to_string(path).map_err(|e| format!("cannot read document-core manifest: {e}"))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|e| format!("cannot read document-core manifest: {e}"))?;
    match value {
        Value::Object(map) => Ok(map),
        _ => Err("document-core manifest root must be an object".into()),
    }
}

fn walk_artifact_tree(
    root: &Path,
    current: &Path,
    files: &mut BTreeSet<String>,
    directories: &mut BTreeSet<String>,
) -> Result<(), String> {
    let entries =
        fs::read_dir(current).map_err(|e| format!("cannot read {}: {e}", current.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", current.display()))?;
        let path = entry.path();
        let rel = posix_relative(root, &path)?;
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!("unsafe document-core artifact entry: {rel}"));
        }
        if meta.file_type().is_dir() {
            directories.insert(rel);
            walk_artifact_tree(root, &path, files, directories)?;
        } else if meta.file_type().is_file() {
            files.insert(rel);
        } else {
            return Err(format!("unsafe document-core artifact entry: {rel}"));
        }
    }
    Ok(())
}

fn verify_tree(root: &Path) -> Result<(), String> {
    let mut expected_files = BTreeSet::new();
    expected_files.insert(MANIFEST_NAME.to_owned());
    let mut expected_directories = BTreeSet::new();
    for spec in PLATFORMS {
        expected_directories.insert(spec.name.to_owned());
        expected_files.insert(format!("{}/{}", spec.name, spec.filename));
    }
    let mut actual_files = BTreeSet::new();
    let mut actual_directories = BTreeSet::new();
    walk_artifact_tree(root, root, &mut actual_files, &mut actual_directories)?;
    if actual_files != expected_files || actual_directories != expected_directories {
        return Err(format!(
            "document-core artifact set differs: expected files {expected_files:?} and directories {expected_directories:?}, got files {actual_files:?} and directories {actual_directories:?}"
        ));
    }
    Ok(())
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn verify_directory_with_inspector(
    root: &Path,
    crate_root: &Path,
    inspector: &mut dyn FnMut(&Path, &str) -> Result<Value, String>,
) -> Result<Value, String> {
    let root_meta = fs::symlink_metadata(root).map_err(|_| {
        format!(
            "missing or unsafe document-core artifact directory: {}",
            root.display()
        )
    })?;
    if root_meta.file_type().is_symlink() || !root_meta.file_type().is_dir() {
        return Err(format!(
            "missing or unsafe document-core artifact directory: {}",
            root.display()
        ));
    }
    let resolved = root.canonicalize().map_err(|_| {
        format!(
            "missing or unsafe document-core artifact directory: {}",
            root.display()
        )
    })?;
    let manifest = load_manifest(&resolved.join(MANIFEST_NAME))?;
    let expected_keys: BTreeSet<&str> = [
        "schema",
        "component",
        "component_version",
        "protocol",
        "rust_toolchain",
        "linux_build_image",
        "windows_target",
        "builds_per_platform",
        "source_date_epoch",
        "source_aggregate_sha256",
        "source_files",
        "artifacts",
    ]
    .into_iter()
    .collect();
    let actual_keys: BTreeSet<&str> = manifest.keys().map(String::as_str).collect();
    if actual_keys != expected_keys {
        return Err(format!("manifest fields differ: {actual_keys:?}"));
    }

    let windows_target = platform_spec("windows-x86_64")
        .map(|s| s.target)
        .unwrap_or("x86_64-pc-windows-gnu");
    let identity: [(&str, Value); 7] = [
        ("schema", json!(1)),
        ("component", json!(COMPONENT)),
        ("component_version", json!(COMPONENT_VERSION)),
        ("protocol", json!(PROTOCOL)),
        ("rust_toolchain", json!(RUST_TOOLCHAIN)),
        ("linux_build_image", json!(LINUX_IMAGE)),
        ("windows_target", json!(windows_target)),
    ];
    for (key, expected) in identity {
        let actual = manifest.get(key);
        if actual != Some(&expected) {
            return Err(format!(
                "manifest {key}: expected {expected}, got {:?}",
                actual
            ));
        }
    }

    let builds_per_platform = manifest.get("builds_per_platform").and_then(Value::as_u64);
    if !matches!(builds_per_platform, Some(1 | 2)) {
        return Err("manifest builds_per_platform must be 1 or 2".into());
    }
    let epoch = manifest.get("source_date_epoch").and_then(Value::as_u64);
    if epoch.is_none() {
        return Err("manifest source_date_epoch must be a non-negative integer".into());
    }

    let sources = source_inventory(crate_root)?;
    let expected_source_files = source_records_to_value(&sources);
    if manifest.get("source_files") != Some(&expected_source_files) {
        return Err("manifest source inventory differs from the current pinned crate".into());
    }
    let aggregate = source_aggregate(&sources);
    if manifest
        .get("source_aggregate_sha256")
        .and_then(Value::as_str)
        != Some(aggregate.as_str())
    {
        return Err("manifest source aggregate differs from the current pinned crate".into());
    }

    verify_tree(&resolved)?;

    let artifact_list = manifest
        .get("artifacts")
        .and_then(Value::as_array)
        .ok_or_else(|| "manifest must declare exactly both document-core artifacts".to_string())?;
    if artifact_list.len() != PLATFORMS.len() {
        return Err("manifest must declare exactly both document-core artifacts".into());
    }

    let mut declared: BTreeMap<String, &Map<String, Value>> = BTreeMap::new();
    for item in artifact_list {
        let obj = item
            .as_object()
            .ok_or_else(|| "manifest contains an invalid artifact record".to_string())?;
        let platform_name = obj
            .get("platform")
            .and_then(Value::as_str)
            .ok_or_else(|| "manifest contains an invalid artifact record".to_string())?;
        if declared.contains_key(platform_name) {
            return Err(format!(
                "manifest repeats artifact platform {platform_name}"
            ));
        }
        declared.insert(platform_name.to_owned(), obj);
    }
    let expected_platforms: BTreeSet<String> =
        PLATFORMS.iter().map(|s| s.name.to_owned()).collect();
    let declared_platforms: BTreeSet<String> = declared.keys().cloned().collect();
    if declared_platforms != expected_platforms {
        return Err(format!(
            "manifest artifact platforms differ: {declared_platforms:?}"
        ));
    }

    let mut artifact_paths: BTreeMap<&'static str, PathBuf> = BTreeMap::new();
    for spec in PLATFORMS {
        let relative = format!("{}/{}", spec.name, spec.filename);
        let path = resolved.join(spec.name).join(spec.filename);
        let meta = require_regular_file(&path, &format!("{} artifact", spec.name))?;
        let item = declared
            .get(spec.name)
            .ok_or_else(|| format!("manifest missing artifact platform {}", spec.name))?;
        if item.get("path").and_then(Value::as_str) != Some(relative.as_str()) {
            return Err(format!("manifest path differs for {}", spec.name));
        }
        if item.get("size").and_then(Value::as_u64) != Some(meta.len()) {
            return Err(format!("manifest size differs for {}", spec.name));
        }
        let digest = item.get("sha256").and_then(Value::as_str);
        let actual_digest = sha256_file(&path)?;
        if !digest.is_some_and(|d| is_sha256_hex(d) && d == actual_digest) {
            return Err(format!("manifest hash differs for {}", spec.name));
        }
        artifact_paths.insert(spec.name, path);
    }

    let mut measured: Vec<Value> = Vec::with_capacity(PLATFORMS.len());
    for spec in PLATFORMS {
        let path = artifact_paths
            .get(spec.name)
            .ok_or_else(|| format!("missing artifact path for {}", spec.name))?;
        measured.push(inspector(path, spec.name)?);
    }
    measured.sort_by(|a, b| {
        let pa = a.get("platform").and_then(Value::as_str).unwrap_or("");
        let pb = b.get("platform").and_then(Value::as_str).unwrap_or("");
        pa.cmp(pb)
    });
    if artifact_list != &measured {
        return Err("manifest artifact metadata differs from measured binaries".into());
    }
    Ok(Value::Object(manifest))
}

pub fn verify_directory(root: &Path, crate_root: &Path) -> Result<Value, String> {
    verify_directory_with_inspector(root, crate_root, &mut inspect_artifact)
}

pub fn verify_self_check(crate_root: &Path) -> Result<String, String> {
    verify_crate_contract(crate_root)?;
    let records = source_inventory(crate_root)?;
    let aggregate = source_aggregate(&records);
    if !is_sha256_hex(&aggregate) {
        return Err("document-core source aggregate is invalid".into());
    }
    if !LINUX_IMAGE
        .ends_with("@sha256:1e7b8460ad8fb3fb0fbe1cd818845159ac896b4fd17452d56e892c291f3b97a8")
    {
        return Err("document-core Linux image is not digest-pinned".into());
    }
    let temp = TempDirGuard::new(&std::env::temp_dir(), "document-core-verifier-self-check-")?;
    let pe = temp.path().join("sample.exe");
    write_synthetic_pe(&pe, 0)?;
    if pe_timestamp(&pe)? != 0 {
        return Err("PE timestamp parser self-check failed".into());
    }
    let protocol = temp.path().join("protocol.bin");
    let mut payload = Vec::new();
    payload.extend_from_slice(b"prefix\0");
    payload.extend_from_slice(PROTOCOL.as_bytes());
    payload.extend_from_slice(b"\0suffix");
    fs::write(&protocol, &payload)
        .map_err(|e| format!("cannot write protocol self-check fixture: {e}"))?;
    inspect_windows_protocol_bytes(&protocol)?;
    Ok(aggregate)
}

// ---------------------------------------------------------------------------
// Reproducible build support (ported from scripts/build_document_core.py)
// ---------------------------------------------------------------------------

fn safe_mount_path(path: &Path, description: &str) -> Result<String, String> {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy().into_owned();
    if text.contains(',') {
        return Err(format!(
            "{description} path contains a Docker --mount separator: {text}"
        ));
    }
    Ok(text)
}

#[cfg(unix)]
fn current_uid_gid() -> String {
    unsafe extern "C" {
        fn getuid() -> u32;
        fn getgid() -> u32;
    }
    // SAFETY: getuid/getgid have no preconditions and cannot fail.
    let (uid, gid) = unsafe { (getuid(), getgid()) };
    format!("{uid}:{gid}")
}

#[cfg(not(unix))]
fn current_uid_gid() -> String {
    "0:0".to_owned()
}

pub fn linux_container_command(
    crate_root: &Path,
    toolchain: &Path,
    workspace: &Path,
    epoch: u64,
) -> Result<Vec<String>, String> {
    let crate_mount = safe_mount_path(crate_root, "crate")?;
    let toolchain_mount = safe_mount_path(toolchain, "toolchain")?;
    let output_mount = safe_mount_path(workspace, "output")?;
    let rustflags = "-C link-arg=-Wl,--build-id=none -C link-arg=-L/output/link";
    let linux_target = platform_spec("linux-x86_64")
        .map(|s| s.target)
        .unwrap_or("x86_64-unknown-linux-gnu");
    Ok(vec![
        "docker".into(),
        "run".into(),
        "--rm".into(),
        "--pull=never".into(),
        "--network=none".into(),
        "--read-only".into(),
        "--cap-drop=ALL".into(),
        "--security-opt=no-new-privileges".into(),
        "--pids-limit=256".into(),
        "--user".into(),
        current_uid_gid(),
        "--workdir".into(),
        "/crate".into(),
        "--mount".into(),
        format!("type=bind,src={crate_mount},dst=/crate,readonly"),
        "--mount".into(),
        format!("type=bind,src={toolchain_mount},dst=/toolchain,readonly"),
        "--mount".into(),
        format!("type=bind,src={output_mount},dst=/output"),
        "--env".into(),
        "CARGO_HOME=/output/cargo-home".into(),
        "--env".into(),
        "CARGO_INCREMENTAL=0".into(),
        "--env".into(),
        "CARGO_NET_OFFLINE=true".into(),
        "--env".into(),
        "CARGO_TARGET_DIR=/output/target".into(),
        "--env".into(),
        "HOME=/output/home".into(),
        "--env".into(),
        "LC_ALL=C".into(),
        "--env".into(),
        format!("RUSTFLAGS={rustflags}"),
        "--env".into(),
        "RUSTC=/toolchain/bin/rustc".into(),
        "--env".into(),
        format!("SOURCE_DATE_EPOCH={epoch}"),
        "--env".into(),
        "TMPDIR=/output/tmp".into(),
        "--env".into(),
        "TZ=UTC".into(),
        LINUX_IMAGE.into(),
        "/toolchain/bin/cargo".into(),
        "build".into(),
        "--release".into(),
        "--locked".into(),
        "--offline".into(),
        "--target".into(),
        linux_target.into(),
        "--manifest-path".into(),
        "/crate/Cargo.toml".into(),
        "--target-dir".into(),
        "/output/target".into(),
    ])
}

pub fn windows_cargo_command(crate_root: &Path, toolchain: &Path, workspace: &Path) -> Vec<String> {
    let windows_target = platform_spec("windows-x86_64")
        .map(|s| s.target)
        .unwrap_or("x86_64-pc-windows-gnu");
    vec![
        toolchain
            .join("bin")
            .join("cargo")
            .to_string_lossy()
            .into_owned(),
        "build".into(),
        "--release".into(),
        "--locked".into(),
        "--offline".into(),
        "--target".into(),
        windows_target.into(),
        "--manifest-path".into(),
        crate_root.join("Cargo.toml").to_string_lossy().into_owned(),
        "--target-dir".into(),
        workspace.join("target").to_string_lossy().into_owned(),
    ]
}

pub fn windows_environment(
    toolchain: &Path,
    workspace: &Path,
    epoch: u64,
) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = std::env::vars().collect();
    env.insert(
        "CARGO_HOME".into(),
        workspace.join("cargo-home").to_string_lossy().into_owned(),
    );
    env.insert("CARGO_INCREMENTAL".into(), "0".into());
    env.insert("CARGO_NET_OFFLINE".into(), "true".into());
    env.insert("LC_ALL".into(), "C".into());
    env.insert(
        "RUSTC".into(),
        toolchain
            .join("bin")
            .join("rustc")
            .to_string_lossy()
            .into_owned(),
    );
    env.insert(
        "RUSTFLAGS".into(),
        "-C link-arg=-Wl,--no-insert-timestamp -C link-arg=-static-libgcc -C link-arg=-static-libstdc++"
            .into(),
    );
    env.insert("SOURCE_DATE_EPOCH".into(), epoch.to_string());
    env.insert("TZ".into(), "UTC".into());
    env
}

pub fn reproducible_hashes(
    builds: &BTreeMap<String, Vec<PathBuf>>,
) -> Result<BTreeMap<String, String>, String> {
    let mut hashes = BTreeMap::new();
    for (platform_name, paths) in builds {
        if paths.len() != 2 {
            return Err(format!(
                "{platform_name} did not complete exactly two clean builds"
            ));
        }
        let first = sha256_file(&paths[0])?;
        let second = sha256_file(&paths[1])?;
        if first != second {
            return Err(format!(
                "two clean {platform_name} builds differ: {first} != {second}"
            ));
        }
        hashes.insert(platform_name.clone(), second);
    }
    Ok(hashes)
}

fn run_build_cmd(
    command: &[String],
    description: &str,
    cwd: Option<&Path>,
    environment: Option<&BTreeMap<String, String>>,
) -> Result<Output, String> {
    let (program, args) = command
        .split_first()
        .ok_or_else(|| format!("cannot {description}: empty command"))?;
    let mut cmd = Command::new(program);
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    if let Some(env) = environment {
        cmd.env_clear();
        for (k, v) in env {
            cmd.env(k, v);
        }
    }
    let output = cmd
        .output()
        .map_err(|e| format!("cannot {description}: {e}"))?;
    if !output.status.success() {
        let detail = decoded_output(&output);
        let detail = detail.trim_end();
        return Err(format!(
            "cannot {description}: exited with status {}\n{detail}",
            output.status
        ));
    }
    Ok(output)
}

fn toolchain_root() -> Result<PathBuf, String> {
    let output = run_build_cmd(
        &[
            "rustup".into(),
            "which".into(),
            "rustc".into(),
            "--toolchain".into(),
            RUST_TOOLCHAIN.into(),
        ],
        &format!("locate Rust {RUST_TOOLCHAIN}"),
        None,
        None,
    )?;
    let rustc_str = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let rustc = PathBuf::from(&rustc_str)
        .canonicalize()
        .map_err(|e| format!("cannot resolve rustc path {rustc_str}: {e}"))?;
    let is_bin = rustc.file_name().and_then(|n| n.to_str()) == Some("rustc")
        && rustc
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            == Some("bin");
    if !is_bin {
        return Err(format!(
            "rustup returned an unexpected rustc path: {}",
            rustc.display()
        ));
    }
    let root = rustc
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| format!("unexpected rustc root: {}", rustc.display()))?
        .to_path_buf();
    for relative in ["bin/cargo", "bin/rustc"] {
        let candidate = root.join(relative);
        let meta = fs::symlink_metadata(&candidate)
            .map_err(|_| format!("Rust toolchain lacks {relative}: {}", candidate.display()))?;
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(format!(
                "Rust toolchain lacks {relative}: {}",
                candidate.display()
            ));
        }
    }
    let version_out = run_build_cmd(
        &[
            root.join("bin/rustc").to_string_lossy().into_owned(),
            "--version".into(),
        ],
        "check pinned rustc",
        None,
        None,
    )?;
    let version_str = String::from_utf8_lossy(&version_out.stdout)
        .trim()
        .to_owned();
    let tokens: Vec<&str> = version_str.split_whitespace().take(2).collect();
    if tokens != ["rustc", RUST_TOOLCHAIN] {
        return Err(format!(
            "rustc is not exactly {RUST_TOOLCHAIN}: {version_str}"
        ));
    }
    for spec in PLATFORMS {
        let target_lib = root
            .join("lib")
            .join("rustlib")
            .join(spec.target)
            .join("lib");
        if !target_lib.is_dir() {
            return Err(format!(
                "Rust {RUST_TOOLCHAIN} target is not installed: {}",
                spec.target
            ));
        }
    }
    Ok(root)
}

fn check_local_tools(toolchain: &Path) -> Result<(), String> {
    run_build_cmd(
        &[
            "docker".into(),
            "image".into(),
            "inspect".into(),
            LINUX_IMAGE.into(),
        ],
        "find the pinned manylinux image",
        None,
        None,
    )?;
    run_build_cmd(
        &["x86_64-w64-mingw32-gcc".into(), "--version".into()],
        "find the pinned Windows GNU linker",
        None,
        None,
    )?;
    run_build_cmd(
        &["readelf".into(), "--version".into()],
        "find readelf",
        None,
        None,
    )?;
    run_build_cmd(
        &["x86_64-w64-mingw32-objdump".into(), "--version".into()],
        "find the Windows PE inspector",
        None,
        None,
    )?;
    run_build_cmd(
        &[
            toolchain.join("bin/cargo").to_string_lossy().into_owned(),
            "--version".into(),
        ],
        "check pinned cargo",
        None,
        None,
    )?;
    Ok(())
}

fn empty_workspace(path: &Path) -> Result<(), String> {
    if path.exists() {
        return Err(format!(
            "clean build workspace already exists: {}",
            path.display()
        ));
    }
    fs::create_dir_all(path).map_err(|e| format!("cannot create {}: {e}", path.display()))
}

fn build_linux(
    crate_root: &Path,
    toolchain: &Path,
    workspace: &Path,
    epoch: u64,
) -> Result<PathBuf, String> {
    empty_workspace(workspace)?;
    let link = workspace.join("link");
    fs::create_dir(&link).map_err(|e| format!("cannot create {}: {e}", link.display()))?;
    fs::write(link.join("libgcc_s.so"), b"INPUT ( -lgcc_eh )\n")
        .map_err(|e| format!("cannot write linker script: {e}"))?;
    for subdir in ["home", "cargo-home", "tmp"] {
        fs::create_dir(workspace.join(subdir))
            .map_err(|e| format!("cannot create {subdir}: {e}"))?;
    }
    let command = linux_container_command(crate_root, toolchain, workspace, epoch)?;
    run_build_cmd(
        &command,
        "build Linux document core in the pinned container",
        None,
        None,
    )?;
    let spec = platform_spec("linux-x86_64")
        .ok_or_else(|| "missing linux-x86_64 platform spec".to_string())?;
    let artifact = workspace
        .join("target")
        .join(spec.target)
        .join("release")
        .join(spec.filename);
    require_regular_file(&artifact, "Linux build output")
        .map_err(|_| format!("Linux build did not produce {}", artifact.display()))?;
    Ok(artifact)
}

fn build_windows(
    crate_root: &Path,
    toolchain: &Path,
    workspace: &Path,
    epoch: u64,
) -> Result<PathBuf, String> {
    empty_workspace(workspace)?;
    fs::create_dir(workspace.join("cargo-home"))
        .map_err(|e| format!("cannot create cargo-home: {e}"))?;
    let command = windows_cargo_command(crate_root, toolchain, workspace);
    let env = windows_environment(toolchain, workspace, epoch);
    run_build_cmd(
        &command,
        "build Windows document core with the pinned GNU target",
        Some(crate_root),
        Some(&env),
    )?;
    let spec = platform_spec("windows-x86_64")
        .ok_or_else(|| "missing windows-x86_64 platform spec".to_string())?;
    let artifact = workspace
        .join("target")
        .join(spec.target)
        .join("release")
        .join(spec.filename);
    require_regular_file(&artifact, "Windows build output")
        .map_err(|_| format!("Windows build did not produce {}", artifact.display()))?;
    Ok(artifact)
}

pub fn write_staging(
    crate_root: &Path,
    staging: &Path,
    binaries: &BTreeMap<String, PathBuf>,
    epoch: u64,
    sources: &[SourceFileRecord],
    builds_per_platform: u64,
) -> Result<Value, String> {
    fs::create_dir(staging).map_err(|e| format!("cannot create {}: {e}", staging.display()))?;
    let mut records = Vec::with_capacity(binaries.len());
    for (platform_name, source) in binaries {
        let spec = platform_spec(platform_name)
            .ok_or_else(|| format!("unknown document-core platform: {platform_name}"))?;
        let destination = staging.join(platform_name).join(spec.filename);
        if let Some(parent) = destination.parent() {
            fs::create_dir(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        fs::copy(source, &destination)
            .map_err(|e| format!("cannot copy {}: {e}", source.display()))?;
        #[cfg(unix)]
        if platform_name == "linux-x86_64" {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&destination)
                .map_err(|e| e.to_string())?
                .permissions();
            perms.set_mode(perms.mode() | 0o111);
            fs::set_permissions(&destination, perms).map_err(|e| e.to_string())?;
        }
        records.push(inspect_artifact(&destination, platform_name)?);
    }
    records.sort_by(|a, b| {
        let pa = a.get("platform").and_then(Value::as_str).unwrap_or("");
        let pb = b.get("platform").and_then(Value::as_str).unwrap_or("");
        pa.cmp(pb)
    });
    let windows_target = platform_spec("windows-x86_64")
        .map(|s| s.target)
        .unwrap_or("x86_64-pc-windows-gnu");
    let manifest = json!({
        "schema": 1,
        "component": COMPONENT,
        "component_version": COMPONENT_VERSION,
        "protocol": PROTOCOL,
        "rust_toolchain": RUST_TOOLCHAIN,
        "linux_build_image": LINUX_IMAGE,
        "windows_target": windows_target,
        "builds_per_platform": builds_per_platform,
        "source_date_epoch": epoch,
        "source_aggregate_sha256": source_aggregate(sources),
        "source_files": source_records_to_value(sources),
        "artifacts": records,
    });
    let serialized = serde_json::to_string_pretty(&manifest)
        .map_err(|e| format!("cannot serialize manifest: {e}"))?;
    fs::write(staging.join(MANIFEST_NAME), format!("{serialized}\n"))
        .map_err(|e| format!("cannot write manifest: {e}"))?;
    verify_directory(staging, crate_root)?;
    Ok(manifest)
}

fn owned_output(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|_| {
        format!(
            "refusing unsafe existing output directory: {}",
            path.display()
        )
    })?;
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return Err(format!(
            "refusing unsafe existing output directory: {}",
            path.display()
        ));
    }
    let marker = path.join(MANIFEST_NAME);
    let text = fs::read_to_string(&marker).map_err(|_| {
        format!(
            "refusing to replace unowned output directory: {}",
            path.display()
        )
    })?;
    let manifest: Value = serde_json::from_str(&text).map_err(|_| {
        format!(
            "refusing to replace unowned output directory: {}",
            path.display()
        )
    })?;
    if manifest.get("schema").and_then(Value::as_u64) != Some(1)
        || manifest.get("component").and_then(Value::as_str) != Some(COMPONENT)
    {
        return Err(format!(
            "refusing to replace unowned output directory: {}",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn rename_exchange(first: &Path, second: &Path) -> Result<(), String> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    unsafe extern "C" {
        fn renameat2(
            olddirfd: i32,
            oldpath: *const i8,
            newdirfd: i32,
            newpath: *const i8,
            flags: u32,
        ) -> i32;
    }

    const AT_FDCWD: i32 = -100;
    const RENAME_EXCHANGE: u32 = 2;

    let first_c = CString::new(first.as_os_str().as_bytes())
        .map_err(|_| "invalid NUL byte in staging path".to_string())?;
    let second_c = CString::new(second.as_os_str().as_bytes())
        .map_err(|_| "invalid NUL byte in output path".to_string())?;
    // SAFETY: both pointers are valid NUL-terminated strings for the duration of the syscall.
    let rc = unsafe {
        renameat2(
            AT_FDCWD,
            first_c.as_ptr(),
            AT_FDCWD,
            second_c.as_ptr(),
            RENAME_EXCHANGE,
        )
    };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        return Err(format!("atomic artifact-directory exchange failed: {err}"));
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn rename_exchange(_first: &Path, _second: &Path) -> Result<(), String> {
    Err("atomic replacement of an existing artifact directory requires Linux".into())
}

pub fn publish_atomically(staging: &Path, output: &Path) -> Result<(), String> {
    if fs::symlink_metadata(output).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!(
            "refusing symlink output directory: {}",
            output.display()
        ));
    }
    if !output.exists() {
        fs::rename(staging, output)
            .map_err(|e| format!("cannot move staging to {}: {e}", output.display()))?;
        return Ok(());
    }
    owned_output(output)?;
    rename_exchange(staging, output)?;
    fs::remove_dir_all(staging)
        .map_err(|e| format!("cannot clean replaced staging directory: {e}"))?;
    Ok(())
}

pub type WriteStagingFn<'a> = dyn FnMut(&Path, &BTreeMap<String, PathBuf>, u64, &[SourceFileRecord], u64) -> Result<Value, String>
    + 'a;

pub struct BuildHooks<'a> {
    pub build_linux: &'a mut dyn FnMut(&Path, u64) -> Result<PathBuf, String>,
    pub build_windows: &'a mut dyn FnMut(&Path, u64) -> Result<PathBuf, String>,
    pub write_staging: &'a mut WriteStagingFn<'a>,
    pub publish_atomically: &'a mut dyn FnMut(&Path, &Path) -> Result<(), String>,
    pub verify_directory: &'a mut dyn FnMut(&Path) -> Result<Value, String>,
}

pub fn build_with_hooks(
    crate_root: &Path,
    output: &Path,
    epoch: u64,
    reproducible: bool,
    initial_sources: Vec<SourceFileRecord>,
    current_sources: &mut dyn FnMut() -> Result<Vec<SourceFileRecord>, String>,
    hooks: &mut BuildHooks<'_>,
) -> Result<Value, String> {
    if fs::symlink_metadata(output).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!(
            "refusing symlink output directory: {}",
            output.display()
        ));
    }
    let builds_per_platform: u64 = if reproducible { 2 } else { 1 };
    let parent = output
        .parent()
        .ok_or_else(|| format!("output directory lacks parent: {}", output.display()))?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("cannot create parent directory {}: {e}", parent.display()))?;
    let temp = TempDirGuard::new(parent, "document-core-build-")?;
    let mut builds: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for spec in PLATFORMS {
        builds.insert(spec.name.to_owned(), Vec::new());
    }
    for seq in 1..=builds_per_platform {
        let artifact = (hooks.build_linux)(&temp.path().join(format!("linux-{seq}")), epoch)?;
        if let Some(list) = builds.get_mut("linux-x86_64") {
            list.push(artifact);
        }
    }
    for seq in 1..=builds_per_platform {
        let artifact = (hooks.build_windows)(&temp.path().join(format!("windows-{seq}")), epoch)?;
        if let Some(list) = builds.get_mut("windows-x86_64") {
            list.push(artifact);
        }
    }
    let hashes = if reproducible {
        reproducible_hashes(&builds)?
    } else {
        BTreeMap::new()
    };
    if current_sources()? != initial_sources {
        return Err("document-core crate changed during the build".into());
    }
    let mut binaries = BTreeMap::new();
    for (platform_name, paths) in &builds {
        let latest = paths
            .last()
            .ok_or_else(|| format!("no build produced for {platform_name}"))?;
        binaries.insert(platform_name.clone(), latest.clone());
    }
    let staging = temp.path().join("publish");
    let manifest = (hooks.write_staging)(
        &staging,
        &binaries,
        epoch,
        &initial_sources,
        builds_per_platform,
    )?;
    (hooks.publish_atomically)(&staging, output)?;
    let _verified = (hooks.verify_directory)(output)?;
    let _ = crate_root;
    let _ = hashes;
    Ok(manifest)
}

pub fn build(
    repo_root: &Path,
    output: &Path,
    epoch: u64,
    reproducible: bool,
) -> Result<Value, String> {
    if !cfg!(target_os = "linux") {
        return Err("the digest-pinned Linux container build requires a Linux host".into());
    }
    if fs::symlink_metadata(output).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!(
            "refusing symlink output directory: {}",
            output.display()
        ));
    }
    let crate_root = crate_dir(repo_root);
    verify_crate_contract(&crate_root)?;
    let initial_sources = source_inventory(&crate_root)?;
    let toolchain = toolchain_root()?;
    check_local_tools(&toolchain)?;

    let mut linux_fn =
        |workspace: &Path, ep: u64| build_linux(&crate_root, &toolchain, workspace, ep);
    let mut windows_fn =
        |workspace: &Path, ep: u64| build_windows(&crate_root, &toolchain, workspace, ep);
    let mut staging_fn =
        |staging: &Path,
         binaries: &BTreeMap<String, PathBuf>,
         ep: u64,
         sources: &[SourceFileRecord],
         bpp: u64| { write_staging(&crate_root, staging, binaries, ep, sources, bpp) };
    let mut publish_fn = |staging: &Path, out: &Path| publish_atomically(staging, out);
    let mut verify_fn = |out: &Path| verify_directory(out, &crate_root);
    let mut current_sources = || source_inventory(&crate_root);

    let mut hooks = BuildHooks {
        build_linux: &mut linux_fn,
        build_windows: &mut windows_fn,
        write_staging: &mut staging_fn,
        publish_atomically: &mut publish_fn,
        verify_directory: &mut verify_fn,
    };
    build_with_hooks(
        &crate_root,
        output,
        epoch,
        reproducible,
        initial_sources,
        &mut current_sources,
        &mut hooks,
    )
}

pub fn build_self_check(crate_root: &Path) -> Result<(), String> {
    verify_crate_contract(crate_root)?;
    let platform_names: BTreeSet<&str> = PLATFORMS.iter().map(|s| s.name).collect();
    let expected: BTreeSet<&str> = ["linux-x86_64", "windows-x86_64"].into_iter().collect();
    if platform_names != expected {
        return Err("document-core platform set is incomplete".into());
    }
    let temp = TempDirGuard::new(&std::env::temp_dir(), "document-core-builder-self-check-")?;
    let command = linux_container_command(
        &temp.path().join("crate"),
        &temp.path().join("toolchain"),
        &temp.path().join("output"),
        0,
    )?;
    let linux_target = platform_spec("linux-x86_64")
        .map(|s| s.target)
        .unwrap_or("x86_64-unknown-linux-gnu");
    let required = [
        "--pull=never",
        "--network=none",
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        LINUX_IMAGE,
        "--locked",
        "--offline",
        linux_target,
    ];
    for token in required {
        if !command.iter().any(|item| item == token) {
            return Err(format!(
                "Linux container command lacks required isolation or pins: {command:?}"
            ));
        }
    }
    let mounts: Vec<&str> = command
        .windows(2)
        .filter_map(|w| (w[0] == "--mount").then_some(w[1].as_str()))
        .collect();
    if mounts.len() != 3 || command.iter().any(|c| c == "--tmpfs" || c == "--volume") {
        return Err(format!(
            "Linux container command must mount only crate/toolchain/output: {mounts:?}"
        ));
    }
    if !mounts.iter().any(|m| m.contains("dst=/crate,readonly")) {
        return Err("Linux crate mount is not read-only".into());
    }
    if !mounts.iter().any(|m| m.contains("dst=/toolchain,readonly")) {
        return Err("Linux toolchain mount is not read-only".into());
    }
    if !mounts
        .iter()
        .any(|m| m.contains("dst=/output") && !m.contains("readonly"))
    {
        return Err("Linux output mount is not writable".into());
    }
    let container_env: Vec<&str> = command
        .windows(2)
        .filter_map(|w| (w[0] == "--env").then_some(w[1].as_str()))
        .collect();
    if !container_env
        .iter()
        .any(|v| v.starts_with("RUSTFLAGS=") && v.contains("--build-id=none"))
    {
        return Err("Linux container build does not disable linker build IDs".into());
    }

    let windows = windows_cargo_command(crate_root, Path::new("/toolchain"), Path::new("/output"));
    let windows_target = platform_spec("windows-x86_64")
        .map(|s| s.target)
        .unwrap_or("x86_64-pc-windows-gnu");
    for token in ["--release", "--locked", "--offline", windows_target] {
        if !windows.iter().any(|w| w == token) {
            return Err(format!("Windows Cargo command lacks {token}: {windows:?}"));
        }
    }
    let win_env = windows_environment(Path::new("/toolchain"), Path::new("/output"), 0);
    if !win_env
        .get("RUSTFLAGS")
        .is_some_and(|v| v.contains("--no-insert-timestamp"))
    {
        return Err("Windows build does not disable the COFF timestamp".into());
    }
    if win_env.get("SOURCE_DATE_EPOCH").map(String::as_str) != Some("0") {
        return Err("Windows build does not preserve SOURCE_DATE_EPOCH".into());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// RPC & CLI dispatch
// ---------------------------------------------------------------------------

pub fn dispatch(repo_root: &Path, request: &Value) -> Result<Value, String> {
    let action = request["action"]
        .as_str()
        .ok_or("document_core action missing")?;
    let crate_root = request["crate"]
        .as_str()
        .map(PathBuf::from)
        .unwrap_or_else(|| crate_dir(repo_root));
    match action {
        "source_inventory" => {
            let records = source_inventory(&crate_root)?;
            Ok(source_records_to_value(&records))
        }
        "source_aggregate" => Ok(Value::String(source_aggregate_for_crate(&crate_root)?)),
        "verify" => {
            let directory = request["directory"]
                .as_str()
                .ok_or("document_core verify requires directory")?;
            verify_directory(Path::new(directory), &crate_root)
        }
        "self_check" => {
            let aggregate = verify_self_check(&crate_root)?;
            build_self_check(&crate_root)?;
            Ok(json!({
                "ok": true,
                "source_aggregate_sha256": aggregate,
            }))
        }
        "build" => {
            let output = request["output_dir"]
                .as_str()
                .map(PathBuf::from)
                .unwrap_or_else(|| repo_root.join("artifacts").join("document-core"));
            let epoch = request["source_date_epoch"].as_u64().unwrap_or(0);
            let reproducible = request["reproducible"].as_bool().unwrap_or(false);
            build(repo_root, &output, epoch, reproducible)
        }
        other => Err(format!("unknown document_core action: {other}")),
    }
}

pub fn cli(repo_root: &Path, args: &[String]) -> Result<(), String> {
    let subcommand = args.first().map(String::as_str).unwrap_or("");
    let crate_root = crate_dir(repo_root);
    match subcommand {
        "source-aggregate" => {
            println!("{}", source_aggregate_for_crate(&crate_root)?);
            Ok(())
        }
        "self-check" => {
            let aggregate = verify_self_check(&crate_root)?;
            build_self_check(&crate_root)?;
            println!("document-core builder/verifier self-check: OK ({aggregate})");
            Ok(())
        }
        "verify" => {
            let mut dir: Option<PathBuf> = None;
            let mut self_check = false;
            let mut as_json = false;
            for arg in &args[1..] {
                match arg.as_str() {
                    "--self-check" => self_check = true,
                    "--json" => as_json = true,
                    other if other.starts_with('-') => {
                        return Err(format!("unknown document-core verify argument: {other}"));
                    }
                    path => {
                        if dir.is_some() {
                            return Err("unexpected extra artifact directory argument".into());
                        }
                        dir = Some(PathBuf::from(path));
                    }
                }
            }
            if self_check {
                if dir.is_some() {
                    return Err("artifact directory cannot be combined with --self-check".into());
                }
                let aggregate = verify_self_check(&crate_root)?;
                println!("document-core verify self-check: OK ({aggregate})");
                return Ok(());
            }
            let target = dir.ok_or("provide an artifact directory or --self-check")?;
            let manifest = verify_directory(&target, &crate_root)?;
            if as_json {
                let text = serde_json::to_string_pretty(&manifest)
                    .map_err(|e| format!("cannot format manifest JSON: {e}"))?;
                println!("{text}");
            } else {
                println!(
                    "verified {} protocol {} for Linux and Windows x86-64",
                    manifest["component"].as_str().unwrap_or(COMPONENT),
                    manifest["protocol"].as_str().unwrap_or(PROTOCOL),
                );
            }
            Ok(())
        }
        "build" => {
            let mut output = repo_root.join("artifacts").join("document-core");
            let mut epoch: u64 = 0;
            let mut reproducible = false;
            let mut self_check = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--output-dir" => {
                        i += 1;
                        output = PathBuf::from(
                            args.get(i).ok_or("--output-dir requires a path argument")?,
                        );
                    }
                    "--source-date-epoch" => {
                        i += 1;
                        let raw = args
                            .get(i)
                            .ok_or("--source-date-epoch requires an integer")?;
                        epoch = raw
                            .parse::<u64>()
                            .map_err(|_| "--source-date-epoch must be non-negative".to_string())?;
                    }
                    "--reproducible" => reproducible = true,
                    "--self-check" => self_check = true,
                    other => {
                        return Err(format!("unknown document-core build argument: {other}"));
                    }
                }
                i += 1;
            }
            if self_check {
                build_self_check(&crate_root)?;
                println!("document-core build self-check: OK");
                return Ok(());
            }
            let manifest = build(repo_root, &output, epoch, reproducible)?;
            if let Some(records) = manifest.get("artifacts").and_then(Value::as_array) {
                for item in records {
                    println!(
                        "{}: {} ({} bytes)",
                        item["platform"].as_str().unwrap_or(""),
                        item["sha256"].as_str().unwrap_or(""),
                        item["size"].as_u64().unwrap_or(0),
                    );
                }
            }
            Ok(())
        }
        _ => Err(
            "usage: narwhal-source-tools document-core <build|verify|source-aggregate|self-check>"
                .into(),
        ),
    }
}
