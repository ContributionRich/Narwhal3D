//! Build and verify reproducible Linux/Windows Narwhal Rust selection-core artifacts
//! and their pinned source binding.
//!
//! Replaces `scripts/build_selection_core.py`, `scripts/verify_selection_core.py`,
//! and `spike/test_selection_core_packaging.py`. The activation producer
//! `native/selection_core/qualify_snap_activation.py` stays and calls [`dispatch`].

use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Component, Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

pub const MANIFEST_NAME: &str = "selection-core-manifest.json";
pub const COMPONENT: &str = "narwhal-selection-core";
pub const COMPONENT_VERSION: &str = "0.1.0";
pub const RUST_TOOLCHAIN: &str = "1.95.0";
pub const ABI_VERSION: u32 = 1;
pub const MAX_GLIBC: (u32, u32) = (2, 35);

pub const EXPECTED_EXPORTS: [&str; 37] = [
    "narwhal_any_projected_segment_crosses_rect_f32",
    "narwhal_any_screen_segment_crosses_rect_f64",
    "narwhal_discrete_snap_survivors_f64",
    "narwhal_dynamic_perp_tan_snaps_f64",
    "narwhal_gumball_polyline_distances_f64",
    "narwhal_intersection_snaps_f64",
    "narwhal_min_screen_rect_distances2_f64",
    "narwhal_nearest_projected_curve_f32",
    "narwhal_nearest_projected_point_f64",
    "narwhal_nearest_projected_polylines_clipped_f64",
    "narwhal_nearest_projected_polylines_f64",
    "narwhal_nearest_projected_sample_f64",
    "narwhal_nearest_screen_polyline_f64",
    "narwhal_ordered_selection_apply_u32",
    "narwhal_oriented_bbox_center_f64",
    "narwhal_pick_crossing_touched_v1",
    "narwhal_pick_hits_v1",
    "narwhal_pick_padded_bounds_f64",
    "narwhal_project_display_points_f64",
    "narwhal_project_points_f32",
    "narwhal_projected_curves_rect_query_f32",
    "narwhal_projected_points_rect_query_f64",
    "narwhal_projected_segments_rect_query_f32",
    "narwhal_projected_snap_distances_f64",
    "narwhal_reached_aabb_indices_f64",
    "narwhal_reached_screen_rect_indices_f64",
    "narwhal_screen_boxes_from_clip_f64",
    "narwhal_screen_boxes_from_world_f64",
    "narwhal_screen_rects_from_aabbs_f64",
    "narwhal_selection_core_abi_version",
    "narwhal_subobject_nearest_polyline_v1",
    "narwhal_subobject_pick_part_v1",
    "narwhal_subobject_toggle_v1",
    "narwhal_triangle_bvh_build_f64",
    "narwhal_triangle_bvh_free",
    "narwhal_triangle_bvh_ray_cast_f64",
    "narwhal_world_rect_hit_mask_f64",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformSpec {
    pub name: &'static str,
    pub target: &'static str,
    pub filename: &'static str,
}

pub const PLATFORMS: [PlatformSpec; 2] = [
    PlatformSpec {
        name: "linux-x86_64",
        target: "x86_64-unknown-linux-gnu",
        filename: "libnarwhal_selection_core.so",
    },
    PlatformSpec {
        name: "windows-x86_64",
        target: "x86_64-pc-windows-gnu",
        filename: "narwhal_selection_core.dll",
    },
];

pub const LINUX_NEEDED: [&str; 3] = ["ld-linux-x86-64.so.2", "libc.so.6", "libgcc_s.so.1"];

pub const WINDOWS_IMPORTS: [&str; 7] = [
    "api-ms-win-core-synch-l1-2-0.dll",
    "bcryptprimitives.dll",
    "kernel32.dll",
    "msvcrt.dll",
    "ntdll.dll",
    "userenv.dll",
    "ws2_32.dll",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRecord {
    pub path: String,
    pub sha256: String,
}

impl SourceRecord {
    pub fn to_json(&self) -> Value {
        json!({
            "path": self.path,
            "sha256": self.sha256,
        })
    }
}

pub fn platform_spec(name: &str) -> Result<PlatformSpec, String> {
    PLATFORMS
        .iter()
        .copied()
        .find(|spec| spec.name == name)
        .ok_or_else(|| format!("unknown selection-core platform: {name}"))
}

pub fn is_valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        fs::File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

pub fn require_regular_file(path: &Path, description: &str) -> Result<fs::Metadata, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|_| format!("missing or unsafe {description}: {}", path.display()))?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(format!(
            "missing or unsafe {description}: {}",
            path.display()
        ));
    }
    Ok(meta)
}

fn posix_relative(base: &Path, path: &Path) -> Result<String, String> {
    let rel = path
        .strip_prefix(base)
        .map_err(|e| format!("path {} outside {}: {e}", path.display(), base.display()))?;
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(segment) => {
                let text = segment
                    .to_str()
                    .ok_or_else(|| format!("non-UTF-8 path component in {}", path.display()))?;
                parts.push(text);
            }
            Component::CurDir => {}
            _ => {
                return Err(format!(
                    "unsafe selection-core artifact path: {}",
                    rel.display()
                ));
            }
        }
    }
    Ok(parts.join("/"))
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("cannot read source directory {}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry
            .map_err(|e| format!("cannot read entry in {}: {e}", dir.display()))?
            .path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "missing or unsafe selection-core source input: {}",
                path.display()
            ));
        }
        if meta.is_dir() {
            collect_rs_files(&path, out)?;
        } else if meta.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
    Ok(())
}

pub fn source_inventory(crate_dir: &Path) -> Result<Vec<SourceRecord>, String> {
    let mut paths = vec![
        crate_dir.join(".cargo").join("config.toml"),
        crate_dir.join("Cargo.lock"),
        crate_dir.join("Cargo.toml"),
        crate_dir.join("rust-toolchain.toml"),
    ];
    let mut rs_files = Vec::new();
    collect_rs_files(&crate_dir.join("src"), &mut rs_files)?;
    let mut keyed_rs = Vec::with_capacity(rs_files.len());
    for path in rs_files {
        let rel = posix_relative(crate_dir, &path)?;
        keyed_rs.push((rel, path));
    }
    keyed_rs.sort_by(|a, b| a.0.cmp(&b.0));
    paths.extend(keyed_rs.into_iter().map(|(_, path)| path));

    let mut records = Vec::with_capacity(paths.len());
    for path in paths {
        require_regular_file(&path, "selection-core source input")?;
        records.push(SourceRecord {
            path: posix_relative(crate_dir, &path)?,
            sha256: sha256_file(&path)?,
        });
    }
    Ok(records)
}

pub fn source_aggregate(records: &[SourceRecord]) -> String {
    let mut digest = Sha256::new();
    for record in records {
        digest.update(record.path.as_bytes());
        digest.update(b"\0");
        digest.update(record.sha256.as_bytes());
        digest.update(b"\n");
    }
    format!("{:x}", digest.finalize())
}

fn run_tool(program: &str, args: &[&str], description: &str) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("cannot inspect {description}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cannot inspect {description}: {program} exited with {}",
            output.status
        ));
    }
    let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
    combined.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok(combined)
}

pub fn parse_elf_header(header: &str) -> Result<(), String> {
    let class_re = Regex::new(r"Class:\s+ELF64").map_err(|e| e.to_string())?;
    let type_re = Regex::new(r"Type:\s+DYN").map_err(|e| e.to_string())?;
    let machine_re =
        Regex::new(r"Machine:\s+Advanced Micro Devices X86-64").map_err(|e| e.to_string())?;
    if !class_re.is_match(header) || !type_re.is_match(header) {
        return Err("Linux selection core is not an ELF64 shared object".into());
    }
    if !machine_re.is_match(header) {
        return Err("Linux selection core is not x86-64".into());
    }
    Ok(())
}

pub fn parse_elf_exports(nm_output: &str) -> Vec<String> {
    let mut exports: Vec<String> = nm_output
        .lines()
        .filter_map(|line| line.split_whitespace().last().map(str::to_owned))
        .collect();
    exports.sort();
    exports
}

pub fn parse_elf_needed(readelf_dynamic: &str) -> Result<Vec<String>, String> {
    let re = Regex::new(r"\(NEEDED\).*Shared library: \[([^\]]+)\]").map_err(|e| e.to_string())?;
    let mut names: Vec<String> = re
        .captures_iter(readelf_dynamic)
        .filter_map(|cap| cap.get(1).map(|m| m.as_str().to_owned()))
        .collect();
    names.sort();
    Ok(names)
}

pub fn parse_elf_max_glibc(version_info: &str) -> Result<(u32, u32), String> {
    let re = Regex::new(r"GLIBC_(\d+)\.(\d+)").map_err(|e| e.to_string())?;
    let mut maximum: Option<(u32, u32)> = None;
    for cap in re.captures_iter(version_info) {
        let major_str = cap.get(1).map(|m| m.as_str()).unwrap_or("");
        let minor_str = cap.get(2).map(|m| m.as_str()).unwrap_or("");
        let major = major_str
            .parse::<u32>()
            .map_err(|e| format!("invalid GLIBC major version {major_str}: {e}"))?;
        let minor = minor_str
            .parse::<u32>()
            .map_err(|e| format!("invalid GLIBC minor version {minor_str}: {e}"))?;
        let pair = (major, minor);
        if maximum.is_none_or(|cur| pair > cur) {
            maximum = Some(pair);
        }
    }
    let Some(max_ver) = maximum else {
        return Err("Linux selection core has no measurable GLIBC requirements".into());
    };
    if max_ver > MAX_GLIBC {
        return Err(format!(
            "Linux selection core requires GLIBC_{}.{}, above GLIBC_{}.{}",
            max_ver.0, max_ver.1, MAX_GLIBC.0, MAX_GLIBC.1
        ));
    }
    Ok(max_ver)
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn verify_linux_abi(path: &Path) -> Result<bool, String> {
    // SAFETY: We only load a hash-verified x86-64 ELF shared object and call its
    // zero-argument pure ABI version function returning u32.
    unsafe {
        let library = libloading::Library::new(path)
            .map_err(|e| format!("cannot execute Linux selection-core ABI probe: {e}"))?;
        let version: libloading::Symbol<'_, unsafe extern "C" fn() -> u32> = library
            .get(b"narwhal_selection_core_abi_version\0")
            .map_err(|e| format!("cannot execute Linux selection-core ABI probe: {e}"))?;
        let actual = version();
        if actual != ABI_VERSION {
            return Err(format!(
                "selection-core ABI is {actual}, expected {ABI_VERSION}"
            ));
        }
    }
    Ok(true)
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn verify_linux_abi(_path: &Path) -> Result<bool, String> {
    Ok(false)
}

pub fn pe_timestamp(path: &Path) -> Result<u32, String> {
    let mut file = fs::File::open(path)
        .map_err(|e| format!("cannot open Windows selection core {}: {e}", path.display()))?;
    let mut mz = [0u8; 2];
    file.read_exact(&mut mz)
        .map_err(|_| "Windows selection core lacks an MZ header".to_string())?;
    if &mz != b"MZ" {
        return Err("Windows selection core lacks an MZ header".into());
    }
    file.seek(SeekFrom::Start(0x3C))
        .map_err(|_| "Windows selection core has a truncated DOS header".to_string())?;
    let mut pe_offset_raw = [0u8; 4];
    file.read_exact(&mut pe_offset_raw)
        .map_err(|_| "Windows selection core has a truncated DOS header".to_string())?;
    let pe_offset = u32::from_le_bytes(pe_offset_raw);
    file.seek(SeekFrom::Start(u64::from(pe_offset)))
        .map_err(|_| "Windows selection core lacks a PE signature".to_string())?;
    let mut pe_sig = [0u8; 4];
    file.read_exact(&mut pe_sig)
        .map_err(|_| "Windows selection core lacks a PE signature".to_string())?;
    if &pe_sig != b"PE\0\0" {
        return Err("Windows selection core lacks a PE signature".into());
    }
    let mut coff = [0u8; 20];
    file.read_exact(&mut coff)
        .map_err(|_| "Windows selection core has a truncated COFF header".to_string())?;
    let machine = u16::from_le_bytes([coff[0], coff[1]]);
    let timestamp = u32::from_le_bytes([coff[4], coff[5], coff[6], coff[7]]);
    if machine != 0x8664 {
        return Err(format!(
            "Windows selection core has machine 0x{machine:04x}, expected x86-64"
        ));
    }
    Ok(timestamp)
}

pub fn parse_pe_objdump(text: &str) -> Result<(Vec<String>, Vec<String>), String> {
    if !text.contains("file format pei-x86-64") || !text.contains("DLL") {
        return Err("Windows selection core is not an x86-64 PE DLL".into());
    }
    let export_re =
        Regex::new(r"(?m)\]\s+\S+\s+(narwhal_[A-Za-z0-9_]+)\s*$").map_err(|e| e.to_string())?;
    let mut exports: Vec<String> = export_re
        .captures_iter(text)
        .filter_map(|cap| cap.get(1).map(|m| m.as_str().to_owned()))
        .collect();
    exports.sort();

    let import_re = Regex::new(r"DLL Name:\s+(\S+)").map_err(|e| e.to_string())?;
    let mut imports: Vec<String> = import_re
        .captures_iter(text)
        .filter_map(|cap| cap.get(1).map(|m| m.as_str().to_ascii_lowercase()))
        .collect();
    imports.sort();
    Ok((exports, imports))
}

fn expected_exports_vec() -> Vec<String> {
    EXPECTED_EXPORTS.iter().map(|s| (*s).to_owned()).collect()
}

fn inspect_linux(path: &Path) -> Result<Map<String, Value>, String> {
    let path_str = path
        .to_str()
        .ok_or_else(|| format!("non-UTF-8 artifact path: {}", path.display()))?;
    let header = run_tool("readelf", &["-h", path_str], "ELF header")?;
    parse_elf_header(&header)?;
    let nm_out = run_tool("nm", &["-D", "--defined-only", path_str], "ELF exports")?;
    let exports = parse_elf_exports(&nm_out);
    if exports != expected_exports_vec() {
        return Err(format!("Linux selection-core exports differ: {exports:?}"));
    }
    let dyn_out = run_tool("readelf", &["-d", path_str], "ELF dependencies")?;
    let needed = parse_elf_needed(&dyn_out)?;
    let expected_needed: Vec<String> = LINUX_NEEDED.iter().map(|s| (*s).to_owned()).collect();
    if needed != expected_needed {
        return Err(format!(
            "unexpected Linux selection-core dependencies: {needed:?}"
        ));
    }
    let ver_out = run_tool(
        "readelf",
        &["--version-info", path_str],
        "ELF symbol versions",
    )?;
    let glibc = parse_elf_max_glibc(&ver_out)?;
    let abi_executed = verify_linux_abi(path)?;

    let mut out = Map::new();
    out.insert("machine".into(), json!("elf64-x86-64"));
    out.insert("exports".into(), json!(exports));
    out.insert("dependencies".into(), json!(needed));
    out.insert(
        "max_glibc".into(),
        json!(format!("{}.{}", glibc.0, glibc.1)),
    );
    out.insert("abi_executed".into(), json!(abi_executed));
    Ok(out)
}

fn inspect_windows(path: &Path) -> Result<Map<String, Value>, String> {
    let path_str = path
        .to_str()
        .ok_or_else(|| format!("non-UTF-8 artifact path: {}", path.display()))?;
    let text = run_tool(
        "x86_64-w64-mingw32-objdump",
        &["-p", path_str],
        "PE metadata",
    )?;
    let (exports, imports) = parse_pe_objdump(&text)?;
    if exports != expected_exports_vec() {
        return Err(format!(
            "Windows selection-core exports differ: {exports:?}"
        ));
    }
    let expected_imports: Vec<String> = WINDOWS_IMPORTS.iter().map(|s| (*s).to_owned()).collect();
    if imports != expected_imports {
        return Err(format!(
            "unexpected Windows selection-core DLL imports: {imports:?}"
        ));
    }
    let timestamp = pe_timestamp(path)?;
    if timestamp != 0 {
        return Err(format!(
            "Windows selection core embeds non-zero COFF timestamp {timestamp}"
        ));
    }

    let mut out = Map::new();
    out.insert("machine".into(), json!("pe32plus-x86-64"));
    out.insert("exports".into(), json!(exports));
    out.insert("dependencies".into(), json!(imports));
    out.insert("coff_timestamp".into(), json!(timestamp));
    out.insert("abi_executed".into(), json!(false));
    Ok(out)
}

pub fn inspect_artifact(path: &Path, platform_name: &str) -> Result<Value, String> {
    let meta = require_regular_file(path, &format!("{platform_name} artifact"))?;
    let spec = platform_spec(platform_name)?;
    let mut record = match platform_name {
        "linux-x86_64" => inspect_linux(path)?,
        "windows-x86_64" => inspect_windows(path)?,
        _ => return Err(format!("unknown selection-core platform: {platform_name}")),
    };
    record.insert("platform".into(), json!(spec.name));
    record.insert("target".into(), json!(spec.target));
    record.insert(
        "path".into(),
        json!(format!("{}/{}", spec.name, spec.filename)),
    );
    record.insert("size".into(), json!(meta.len()));
    record.insert("sha256".into(), json!(sha256_file(path)?));
    record.insert("abi".into(), json!(ABI_VERSION));
    Ok(Value::Object(record))
}

fn collect_artifact_paths(
    root: &Path,
    dir: &Path,
    out: &mut BTreeSet<String>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("cannot read artifact directory {}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry
            .map_err(|e| format!("cannot read entry in {}: {e}", dir.display()))?
            .path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
        if meta.file_type().is_symlink() || (!meta.is_file() && !meta.is_dir()) {
            let rel = path
                .strip_prefix(root)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| path.display().to_string());
            return Err(format!("unsafe selection-core artifact entry: {rel}"));
        }
        if meta.is_dir() {
            collect_artifact_paths(root, &path, out)?;
        } else if meta.is_file() {
            let rel = posix_relative(root, &path)?;
            if rel.split('/').any(|part| part == "..") {
                return Err(format!("unsafe selection-core artifact path: {rel}"));
            }
            out.insert(rel);
        }
    }
    Ok(())
}

pub fn verify_directory_with_inspector<F>(
    root: &Path,
    crate_dir: &Path,
    mut inspector: F,
) -> Result<Value, String>
where
    F: FnMut(&Path, &str) -> Result<Value, String>,
{
    let root = root
        .canonicalize()
        .map_err(|e| format!("cannot resolve artifact directory {}: {e}", root.display()))?;
    let manifest_path = root.join(MANIFEST_NAME);
    require_regular_file(&manifest_path, "selection-core manifest")?;
    let raw = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("cannot read selection-core manifest: {e}"))?;
    let manifest: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("cannot read selection-core manifest: {e}"))?;

    let expected_identity: [(&str, Value); 5] = [
        ("schema", json!(1)),
        ("component", json!(COMPONENT)),
        ("component_version", json!(COMPONENT_VERSION)),
        ("rust_toolchain", json!(RUST_TOOLCHAIN)),
        ("abi", json!(ABI_VERSION)),
    ];
    for (key, expected) in expected_identity {
        let actual = manifest.get(key);
        if actual != Some(&expected) {
            return Err(format!(
                "manifest {key}: expected {expected}, got {}",
                actual.map_or_else(|| "null".to_string(), Value::to_string)
            ));
        }
    }

    match manifest.get("source_date_epoch").and_then(Value::as_i64) {
        Some(epoch) if epoch >= 0 => {}
        _ => return Err("manifest source_date_epoch must be a non-negative integer".into()),
    }

    let sources = source_inventory(crate_dir)?;
    let expected_sources = Value::Array(sources.iter().map(SourceRecord::to_json).collect());
    if manifest.get("source_files") != Some(&expected_sources) {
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

    let mut expected_paths = BTreeSet::new();
    expected_paths.insert(MANIFEST_NAME.to_string());
    for spec in PLATFORMS {
        expected_paths.insert(format!("{}/{}", spec.name, spec.filename));
    }
    let mut actual_paths = BTreeSet::new();
    collect_artifact_paths(&root, &root, &mut actual_paths)?;
    if actual_paths != expected_paths {
        return Err(format!(
            "selection-core artifact set differs: expected {:?}, got {:?}",
            expected_paths, actual_paths
        ));
    }

    let declared_list = manifest
        .get("artifacts")
        .and_then(Value::as_array)
        .filter(|list| list.len() == PLATFORMS.len())
        .ok_or("manifest must declare exactly both selection-core artifacts")?;

    let mut declared: BTreeMap<String, &Value> = BTreeMap::new();
    for item in declared_list {
        let Some(platform) = item
            .as_object()
            .and_then(|obj| obj.get("platform"))
            .and_then(Value::as_str)
        else {
            return Err("manifest contains an invalid artifact record".into());
        };
        if declared.insert(platform.to_owned(), item).is_some() {
            return Err(format!("manifest repeats artifact platform {platform}"));
        }
    }
    let expected_platforms: BTreeSet<String> =
        PLATFORMS.iter().map(|spec| spec.name.to_owned()).collect();
    let declared_platforms: BTreeSet<String> = declared.keys().cloned().collect();
    if declared_platforms != expected_platforms {
        return Err(format!(
            "manifest artifact platforms differ: {:?}",
            declared_platforms
        ));
    }

    // Never execute or deeply inspect an artifact until its declared name, size and
    // cryptographic hash match. This keeps a corrupted/mutated ELF out of dlopen.
    let mut measured = Vec::with_capacity(PLATFORMS.len());
    for spec in PLATFORMS {
        let relative = format!("{}/{}", spec.name, spec.filename);
        let path = root.join(spec.name).join(spec.filename);
        let meta = require_regular_file(&path, &format!("{} artifact", spec.name))?;
        let record = declared
            .get(spec.name)
            .ok_or_else(|| format!("missing manifest record for {}", spec.name))?;
        if record.get("path").and_then(Value::as_str) != Some(relative.as_str()) {
            return Err(format!("manifest path differs for {}", spec.name));
        }
        if record.get("size").and_then(Value::as_u64) != Some(meta.len()) {
            return Err(format!("manifest size differs for {}", spec.name));
        }
        let digest = record.get("sha256").and_then(Value::as_str);
        let actual_digest = sha256_file(&path)?;
        if !digest.is_some_and(|d| is_valid_sha256(d) && d == actual_digest) {
            return Err(format!("manifest hash differs for {}", spec.name));
        }
        measured.push(inspector(&path, spec.name)?);
    }
    measured.sort_by(|a, b| {
        let a_plat = a.get("platform").and_then(Value::as_str).unwrap_or("");
        let b_plat = b.get("platform").and_then(Value::as_str).unwrap_or("");
        a_plat.cmp(b_plat)
    });
    if *declared_list != measured {
        return Err("manifest artifact metadata differs from measured binaries".into());
    }
    Ok(manifest)
}

pub fn verify_directory(root: &Path, crate_dir: &Path) -> Result<Value, String> {
    verify_directory_with_inspector(root, crate_dir, inspect_artifact)
}

pub fn cargo_command(action: &str, target: &str) -> Result<Vec<String>, String> {
    match action {
        "build" => Ok(vec![
            "cargo".into(),
            format!("+{RUST_TOOLCHAIN}"),
            "build".into(),
            "--release".into(),
            "--locked".into(),
            "--offline".into(),
            "--target".into(),
            target.into(),
        ]),
        "clean" => Ok(vec![
            "cargo".into(),
            format!("+{RUST_TOOLCHAIN}"),
            "clean".into(),
        ]),
        _ => Err(format!("unsupported Cargo action: {action}")),
    }
}

pub fn cargo_environment(epoch: u64) -> [(&'static str, String); 4] {
    [
        ("CARGO_INCREMENTAL", "0".into()),
        ("LC_ALL", "C".into()),
        ("SOURCE_DATE_EPOCH", epoch.to_string()),
        ("TZ", "UTC".into()),
    ]
}

fn run_cargo(crate_dir: &Path, args: &[String], epoch: u64) -> Result<(), String> {
    let Some((program, rest)) = args.split_first() else {
        return Err("empty cargo command".into());
    };
    let mut command = Command::new(program);
    command.args(rest).current_dir(crate_dir);
    for (key, value) in cargo_environment(epoch) {
        command.env(key, value);
    }
    let status = command
        .status()
        .map_err(|e| format!("command failed: {}: {e}", args.join(" ")))?;
    if !status.success() {
        return Err(format!("command failed: {}: {status}", args.join(" ")));
    }
    Ok(())
}

pub fn resolve_cargo_target_dir(
    crate_dir: &Path,
    cargo_target_dir: Option<&std::ffi::OsStr>,
) -> PathBuf {
    match cargo_target_dir.filter(|value| !value.is_empty()) {
        Some(value) => {
            let path = PathBuf::from(value);
            if path.is_relative() {
                crate_dir.join(path)
            } else {
                path
            }
        }
        None => crate_dir.join("target"),
    }
}

fn compile_artifacts(
    crate_dir: &Path,
    epoch: u64,
    clean: bool,
) -> Result<BTreeMap<String, PathBuf>, String> {
    if clean {
        let clean_cmd = cargo_command("clean", "")?;
        run_cargo(crate_dir, &clean_cmd, epoch)?;
    }
    let env_target = std::env::var_os("CARGO_TARGET_DIR");
    let target_root = resolve_cargo_target_dir(crate_dir, env_target.as_deref());
    let mut outputs = BTreeMap::new();
    for spec in PLATFORMS {
        let build_cmd = cargo_command("build", spec.target)?;
        run_cargo(crate_dir, &build_cmd, epoch)?;
        outputs.insert(
            spec.name.to_owned(),
            target_root
                .join(spec.target)
                .join("release")
                .join(spec.filename),
        );
    }
    Ok(outputs)
}

pub fn write_staging_with_inspector<F>(
    crate_dir: &Path,
    staging: &Path,
    binaries: &BTreeMap<String, PathBuf>,
    epoch: u64,
    mut inspector: F,
) -> Result<Value, String>
where
    F: FnMut(&Path, &str) -> Result<Value, String>,
{
    let sources = source_inventory(crate_dir)?;
    let mut records = Vec::with_capacity(binaries.len());
    for (platform_name, source) in binaries {
        let spec = platform_spec(platform_name)?;
        let destination = staging.join(spec.name).join(spec.filename);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        fs::copy(source, &destination).map_err(|e| {
            format!(
                "cannot copy {} to {}: {e}",
                source.display(),
                destination.display()
            )
        })?;
        records.push(inspector(&destination, platform_name)?);
    }
    records.sort_by(|a, b| {
        let a_plat = a.get("platform").and_then(Value::as_str).unwrap_or("");
        let b_plat = b.get("platform").and_then(Value::as_str).unwrap_or("");
        a_plat.cmp(b_plat)
    });
    let manifest = json!({
        "schema": 1,
        "component": COMPONENT,
        "component_version": COMPONENT_VERSION,
        "rust_toolchain": RUST_TOOLCHAIN,
        "abi": ABI_VERSION,
        "source_date_epoch": epoch,
        "source_aggregate_sha256": source_aggregate(&sources),
        "source_files": sources.iter().map(SourceRecord::to_json).collect::<Vec<_>>(),
        "artifacts": records,
    });
    let mut formatted = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    formatted.push('\n');
    fs::write(staging.join(MANIFEST_NAME), formatted)
        .map_err(|e| format!("cannot write manifest in {}: {e}", staging.display()))?;
    verify_directory_with_inspector(staging, crate_dir, inspector)?;
    Ok(manifest)
}

pub fn replace_output(staging: &Path, output: &Path) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(output) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "refusing symlink output directory: {}",
                output.display()
            ));
        }
        if !meta.is_dir() {
            return Err(format!(
                "output exists and is not a directory: {}",
                output.display()
            ));
        }
        let marker = output.join(MANIFEST_NAME);
        let raw = fs::read_to_string(&marker).map_err(|_| {
            format!(
                "refusing to replace an unowned output directory: {}",
                output.display()
            )
        })?;
        let identity: Value = serde_json::from_str(&raw).map_err(|_| {
            format!(
                "refusing to replace an unowned output directory: {}",
                output.display()
            )
        })?;
        if identity.get("schema").and_then(Value::as_i64) != Some(1)
            || identity.get("component").and_then(Value::as_str) != Some(COMPONENT)
        {
            return Err(format!(
                "refusing to replace an unowned output directory: {}",
                output.display()
            ));
        }
        fs::remove_dir_all(output)
            .map_err(|e| format!("cannot remove previous output {}: {e}", output.display()))?;
    }
    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    fs::rename(staging, output).map_err(|e| {
        format!(
            "cannot move staged output {} to {}: {e}",
            staging.display(),
            output.display()
        )
    })?;
    Ok(())
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn create(parent: &Path, prefix: &str) -> Result<Self, String> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let pid = std::process::id();
        for _ in 0..1000 {
            let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!("{prefix}{pid}-{serial}"));
            match fs::create_dir(&candidate) {
                Ok(()) => return Ok(Self(candidate)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(format!(
                        "cannot create temporary directory {}: {e}",
                        candidate.display()
                    ));
                }
            }
        }
        Err("cannot allocate temporary build directory".into())
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn artifact_hashes(manifest: &Value) -> Result<BTreeMap<String, String>, String> {
    let list = manifest
        .get("artifacts")
        .and_then(Value::as_array)
        .ok_or("manifest lacks artifacts array")?;
    let mut map = BTreeMap::new();
    for item in list {
        let platform = item
            .get("platform")
            .and_then(Value::as_str)
            .ok_or("artifact record lacks platform")?;
        let digest = item
            .get("sha256")
            .and_then(Value::as_str)
            .ok_or("artifact record lacks sha256")?;
        map.insert(platform.to_owned(), digest.to_owned());
    }
    Ok(map)
}

fn one_build(
    crate_dir: &Path,
    parent: &Path,
    epoch: u64,
    clean: bool,
    label: &str,
) -> Result<(PathBuf, Value), String> {
    let binaries = compile_artifacts(crate_dir, epoch, clean)?;
    let staging = parent.join(label);
    fs::create_dir(&staging)
        .map_err(|e| format!("cannot create staging directory {}: {e}", staging.display()))?;
    let manifest =
        write_staging_with_inspector(crate_dir, &staging, &binaries, epoch, inspect_artifact)?;
    Ok((staging, manifest))
}

pub fn resolve_output_dir(output: &Path) -> Result<(PathBuf, PathBuf), String> {
    let absolute = if output.is_absolute() {
        output.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("cannot determine working directory: {e}"))?
            .join(output)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    let output_parent = normalized
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| format!("output path has no parent: {}", output.display()))?;
    fs::create_dir_all(output_parent)
        .map_err(|e| format!("cannot create {}: {e}", output_parent.display()))?;
    let canonical_parent = output_parent
        .canonicalize()
        .map_err(|e| format!("cannot resolve {}: {e}", output_parent.display()))?;
    let output_name = normalized
        .file_name()
        .ok_or_else(|| format!("output path has no filename: {}", output.display()))?;
    let resolved_output = canonical_parent.join(output_name);
    Ok((canonical_parent, resolved_output))
}

pub fn build(
    crate_dir: &Path,
    output: &Path,
    epoch: u64,
    reproducible: bool,
) -> Result<Value, String> {
    let (canonical_parent, resolved_output) = resolve_output_dir(output)?;

    // Fail closed before compiling if output is a symlink or unowned directory.
    if let Ok(meta) = fs::symlink_metadata(&resolved_output) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "refusing symlink output directory: {}",
                resolved_output.display()
            ));
        }
        if !meta.is_dir() {
            return Err(format!(
                "output exists and is not a directory: {}",
                resolved_output.display()
            ));
        }
        let marker = resolved_output.join(MANIFEST_NAME);
        let owned = fs::read_to_string(&marker)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .is_some_and(|id| {
                id.get("schema").and_then(Value::as_i64) == Some(1)
                    && id.get("component").and_then(Value::as_str) == Some(COMPONENT)
            });
        if !owned {
            return Err(format!(
                "refusing to replace an unowned output directory: {}",
                resolved_output.display()
            ));
        }
    }

    let temporary = TempDirGuard::create(&canonical_parent, "selection-core-build-")?;
    let (first, first_manifest) = one_build(crate_dir, &temporary.0, epoch, true, "first")?;
    let (final_dir, final_manifest) = if reproducible {
        let (second, second_manifest) = one_build(crate_dir, &temporary.0, epoch, true, "second")?;
        let first_hashes = artifact_hashes(&first_manifest)?;
        let second_hashes = artifact_hashes(&second_manifest)?;
        if first_hashes != second_hashes {
            return Err(format!(
                "clean selection-core builds are not reproducible: {first_hashes:?} != {second_hashes:?}"
            ));
        }
        (second, second_manifest)
    } else {
        (first, first_manifest)
    };

    let publish = temporary.0.join("publish");
    fs::rename(&final_dir, &publish)
        .map_err(|e| format!("cannot prepare publish directory: {e}"))?;
    replace_output(&publish, &resolved_output)?;
    let verified = verify_directory(&resolved_output, crate_dir)?;
    if let Some(records) = verified.get("artifacts").and_then(Value::as_array) {
        for item in records {
            let platform = item.get("platform").and_then(Value::as_str).unwrap_or("");
            let digest = item.get("sha256").and_then(Value::as_str).unwrap_or("");
            let size = item.get("size").and_then(Value::as_u64).unwrap_or(0);
            println!("{platform}: {digest} ({size} bytes)");
        }
    }
    if reproducible {
        println!("reproducibility: two clean builds matched for both targets");
    }
    Ok(final_manifest)
}

pub fn build_self_check() -> Result<(), String> {
    let names: BTreeSet<&str> = PLATFORMS.iter().map(|spec| spec.name).collect();
    let expected: BTreeSet<&str> = ["linux-x86_64", "windows-x86_64"].into_iter().collect();
    if names != expected {
        return Err("selection-core platform set is incomplete".into());
    }
    for spec in PLATFORMS {
        let clean = cargo_command("clean", spec.target)?;
        let build = cargo_command("build", spec.target)?;
        let expected_clean = vec![
            "cargo".to_string(),
            format!("+{RUST_TOOLCHAIN}"),
            "clean".to_string(),
        ];
        if clean != expected_clean {
            return Err(format!("unsafe Cargo clean command: {clean:?}"));
        }
        let toolchain_arg = format!("+{RUST_TOOLCHAIN}");
        if !build.iter().any(|a| a == &toolchain_arg)
            || !build.iter().any(|a| a == "--release")
            || !build.iter().any(|a| a == "--locked")
            || !build.iter().any(|a| a == "--offline")
        {
            return Err(format!("unsafe Cargo build command: {build:?}"));
        }
    }
    Ok(())
}

pub fn verify_self_check(crate_dir: &Path) -> Result<String, String> {
    let sources = source_inventory(crate_dir)?;
    let aggregate = source_aggregate(&sources);
    let strictly_sorted = EXPECTED_EXPORTS.windows(2).all(|pair| pair[0] < pair[1]);
    if !is_valid_sha256(&aggregate) || EXPECTED_EXPORTS.len() != 37 || !strictly_sorted {
        return Err("selection-core verifier constants are invalid".into());
    }
    let toolchain = fs::read_to_string(crate_dir.join("rust-toolchain.toml"))
        .map_err(|e| format!("cannot read rust-toolchain.toml: {e}"))?;
    let config = fs::read_to_string(crate_dir.join(".cargo").join("config.toml"))
        .map_err(|e| format!("cannot read .cargo/config.toml: {e}"))?;
    if !toolchain.contains(RUST_TOOLCHAIN) {
        return Err(format!("pinned toolchain file lacks {RUST_TOOLCHAIN}"));
    }
    for spec in PLATFORMS {
        if !toolchain.contains(spec.target) {
            return Err(format!("pinned toolchain file lacks {}", spec.target));
        }
    }
    if !config.contains("--build-id=none") || !config.contains("--no-insert-timestamp") {
        return Err("deterministic linker flags are absent".into());
    }
    Ok(aggregate)
}

fn default_repo_root() -> Result<PathBuf, String> {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| "source root missing".into())
}

fn request_path(value: &Value, what: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(
        value
            .as_str()
            .ok_or_else(|| format!("selection-core {what} missing"))?,
    );
    if !path.is_absolute() {
        return Err(format!("selection-core {what} must be absolute"));
    }
    Ok(path)
}

/// JSON transport for `native/selection_core/qualify_snap_activation.py`, which keeps
/// activation, backup, rollback and host qualification but owns no artifact policy.
pub fn dispatch(request: &Value) -> Result<Value, String> {
    let crate_dir = request_path(&request["root"], "root")?
        .join("native")
        .join("selection_core");
    match request["action"].as_str() {
        Some("metadata") => Ok(json!({
            "manifest_name": MANIFEST_NAME,
            "expected_exports": &EXPECTED_EXPORTS[..],
        })),
        Some("inventory") => Ok(source_inventory(&crate_dir)?
            .iter()
            .map(SourceRecord::to_json)
            .collect()),
        Some("aggregate") => {
            let field = |record: &Value, key: &str| {
                record[key]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("selection-core source record lacks {key}"))
            };
            let records = request["records"]
                .as_array()
                .filter(|records| !records.is_empty())
                .ok_or("selection-core source records missing")?
                .iter()
                .map(|record| {
                    Ok(SourceRecord {
                        path: field(record, "path")?,
                        sha256: field(record, "sha256")?,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            Ok(json!(source_aggregate(&records)))
        }
        Some("verify_directory") => verify_directory(
            &request_path(&request["directory"], "artifact directory")?,
            &crate_dir,
        ),
        Some("write_staging") => {
            let binaries = request["binaries"]
                .as_object()
                .ok_or("selection-core binaries missing")?
                .iter()
                .map(|(platform, path)| Ok((platform.clone(), request_path(path, "binary")?)))
                .collect::<Result<BTreeMap<_, _>, String>>()?;
            let epoch = request["epoch"]
                .as_u64()
                .ok_or("selection-core epoch must be a non-negative integer")?;
            write_staging_with_inspector(
                &crate_dir,
                &request_path(&request["staging"], "staging directory")?,
                &binaries,
                epoch,
                inspect_artifact,
            )
        }
        other => Err(format!(
            "unknown selection-core action: {}",
            other.unwrap_or("")
        )),
    }
}

pub fn cli_main(args: &[String]) -> i32 {
    match cli_run(args) {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("{message}");
            1
        }
    }
}

fn cli_run(args: &[String]) -> Result<(), String> {
    let subcommand = args.first().map(String::as_str).unwrap_or("");
    let root = default_repo_root()?;
    let crate_dir = root.join("native").join("selection_core");

    match subcommand {
        "build" => {
            let mut output_dir = root.join("artifacts").join("selection-core");
            let mut epoch: u64 = 0;
            let mut reproducible = false;
            let mut self_check = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--output-dir" => {
                        i += 1;
                        let value = args
                            .get(i)
                            .ok_or("selection-core build failed: --output-dir requires a value")?;
                        output_dir = PathBuf::from(value);
                    }
                    "--source-date-epoch" => {
                        i += 1;
                        let value = args.get(i).ok_or(
                            "selection-core build failed: --source-date-epoch requires a value",
                        )?;
                        let parsed = value.parse::<i64>().map_err(|_| {
                            format!(
                                "selection-core build failed: invalid --source-date-epoch: {value}"
                            )
                        })?;
                        if parsed < 0 {
                            return Err(
                                "selection-core build failed: --source-date-epoch must be non-negative"
                                    .into(),
                            );
                        }
                        epoch = parsed as u64;
                    }
                    "--reproducible" => reproducible = true,
                    "--self-check" => self_check = true,
                    other => {
                        return Err(format!(
                            "selection-core build failed: unknown argument: {other}"
                        ));
                    }
                }
                i += 1;
            }
            if self_check {
                build_self_check().map_err(|e| format!("selection-core build failed: {e}"))?;
                println!("selection-core build self-check: OK");
            } else {
                build(&crate_dir, &output_dir, epoch, reproducible)
                    .map_err(|e| format!("selection-core build failed: {e}"))?;
            }
            Ok(())
        }
        "verify" => {
            let mut artifacts: Option<PathBuf> = None;
            let mut self_check = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--self-check" => self_check = true,
                    other if other.starts_with('-') => {
                        return Err(format!(
                            "selection-core verification failed: unknown argument: {other}"
                        ));
                    }
                    path => {
                        if artifacts.is_some() {
                            return Err(
                                "selection-core verification failed: unexpected extra argument"
                                    .into(),
                            );
                        }
                        artifacts = Some(PathBuf::from(path));
                    }
                }
                i += 1;
            }
            if self_check {
                let aggregate = verify_self_check(&crate_dir)
                    .map_err(|e| format!("selection-core verification failed: {e}"))?;
                println!("selection-core verify self-check: OK ({aggregate})");
            } else if let Some(dir) = artifacts {
                let manifest = verify_directory(&dir, &crate_dir)
                    .map_err(|e| format!("selection-core verification failed: {e}"))?;
                let component = manifest
                    .get("component")
                    .and_then(Value::as_str)
                    .unwrap_or(COMPONENT);
                let abi = manifest
                    .get("abi")
                    .and_then(Value::as_u64)
                    .unwrap_or(u64::from(ABI_VERSION));
                println!("verified {component} ABI {abi} for Linux and Windows x86-64");
            } else {
                return Err(
                    "selection-core verification failed: provide an artifact directory or --self-check"
                        .into(),
                );
            }
            Ok(())
        }
        _ => Err("usage: narwhal-source-tools selection-core <build|verify> [options]".into()),
    }
}
