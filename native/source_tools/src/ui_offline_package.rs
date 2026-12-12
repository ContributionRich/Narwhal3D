//! UI designer bundle stage integrity and offline resource closure.
//!
//! Caller policy ported from `scripts/build_ui_bundle.py`: `icon_names` and
//! `validate_stage`. This module owns only the UI manifest/input/hash/byte
//! coverage, recursive icon references, document-relative DOM versus
//! stylesheet-relative CSS URL resolution and network-API refusal. It owns no
//! ZIP parsing/writing and applies no Windows EXE footer/manifest/identity
//! admission.
//!
//! ZIP activation is deliberately NOT provided here. The qualified shared
//! boundary is the proposed `packaging/windows/portable/src/archive.rs`
//! (`inspect_zip`, bounded `read_member`, `write_zip`, `ArchiveLimits`) owned
//! by T10, which is not present at this pin. Issue #807 forbids a second
//! ZIP parser/helper (including a direct `zip`-crate substitute) before that
//! contract lands, so `validate_zip`/`make_zip` below fail closed. Production
//! `scripts/build_ui_bundle.py` therefore retains its original Python
//! `validate_zip`/`make_zip` bodies until T10 lands; only the offline stage
//! policy is routed to Rust. The UI budgets below (16 MiB per file, 128 MiB
//! total) are the values to pass to T10's `ArchiveLimits` at activation time.
use regex::Regex;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub const MAX_FILE: u64 = 16 * 1024 * 1024;
pub const MAX_TOTAL: u64 = 128 * 1024 * 1024;
pub const NAME: &str = "Narwhal3D-UI-Designer";

/// UI caller's ZIP budgets to pass to T10's shared archive boundary unchanged
/// when production ZIP activation lands. Defining the budgets is not a ZIP
/// implementation; no parser/writer is provided by this module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArchiveLimits {
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
}

pub const UI_ARCHIVE_LIMITS: ArchiveLimits = ArchiveLimits {
    max_file_bytes: MAX_FILE,
    max_total_bytes: MAX_TOTAL,
};

const FORBIDDEN_PARTS: [&str; 10] = [
    "More_Data",
    "vendor",
    "tools",
    "bug_reports",
    "artifacts",
    "tmp",
    ".git",
    "__pycache__",
    "target",
    "windows build",
];
const FORBIDDEN_SUFFIXES: [&str; 8] = [
    ".3dm", ".blend", ".blend1", ".dll", ".so", ".exe", ".pyc", ".env",
];

fn normalized_posix(name: &str) -> String {
    let absolute = name.starts_with('/');
    let joined = name
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect::<Vec<_>>()
        .join("/");
    if absolute {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

/// Replicates the Python `safe_name` admission for bundle-relative POSIX paths,
/// including its normalization, forbidden-part and forbidden-suffix rules.
pub fn safe_name(name: &str) -> Result<(), String> {
    let rejected = || format!("unsafe/excluded bundle path: {name}");
    if name.is_empty()
        || normalized_posix(name) != name
        || name.contains('\\')
        || name.contains(':')
        || name.starts_with('/')
    {
        return Err(rejected());
    }
    let parts: Vec<&str> = name.split('/').collect();
    if parts.iter().any(|part| *part == ".." || *part == ".") {
        return Err(rejected());
    }
    if parts
        .iter()
        .any(|part| FORBIDDEN_PARTS.contains(part) || *part == ".env" || part.starts_with(".env."))
    {
        return Err(rejected());
    }
    let last = parts.last().copied().unwrap_or("");
    if let Some(dot) = last.rfind('.') {
        if dot > 0 {
            let suffix = last[dot..].to_ascii_lowercase();
            if FORBIDDEN_SUFFIXES.contains(&suffix.as_str()) {
                return Err(rejected());
            }
        }
    }
    Ok(())
}

/// Recursively collect every non-empty string value stored under an `"icon"` key.
pub fn icon_names(value: &Value) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                if key == "icon" {
                    if let Some(icon) = item.as_str() {
                        if !icon.is_empty() {
                            found.insert(icon.to_owned());
                        }
                    }
                }
                found.extend(icon_names(item));
            }
        }
        Value::Array(items) => {
            for item in items {
                found.extend(icon_names(item));
            }
        }
        _ => {}
    }
    found
}

fn network_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"\b(?:fetch|XMLHttpRequest|WebSocket|sendBeacon)\s*\(")
            .expect("network API pattern")
    })
}
fn src_href_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| Regex::new(r#"(?:src|href)=["']([^"']+)"#).expect("src/href pattern"))
}
fn url_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| Regex::new(r#"url\(["']?([^\)"']+)"#).expect("url() pattern"))
}

/// Collect stage files by bundle-relative POSIX name. Symlinks are reported through
/// the flag and are never followed into directories; a symlink to a regular file is
/// listed (matching the previous `Path.is_file` walk) so the caller can refuse it.
fn walk_stage(stage: &Path) -> Result<(BTreeMap<String, PathBuf>, bool), String> {
    fn collect(
        dir: &Path,
        prefix: &str,
        files: &mut BTreeMap<String, PathBuf>,
        any_symlink: &mut bool,
    ) -> Result<(), String> {
        let mut entries: Vec<PathBuf> = fs::read_dir(dir)
            .map_err(|e| format!("stage directory unreadable: {}: {e}", dir.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("stage directory unreadable: {}: {e}", dir.display()))?
            .into_iter()
            .map(|entry| entry.path())
            .collect();
        entries.sort();
        for path in entries {
            let file_name = path
                .file_name()
                .ok_or("stage entry without a file name")?
                .to_string_lossy()
                .into_owned();
            let rel = if prefix.is_empty() {
                file_name.clone()
            } else {
                format!("{prefix}/{file_name}")
            };
            let metadata = fs::symlink_metadata(&path)
                .map_err(|e| format!("stage entry unreadable: {rel}: {e}"))?;
            if metadata.file_type().is_symlink() {
                *any_symlink = true;
                if path.is_file() {
                    files.insert(rel, path);
                }
                continue;
            }
            if metadata.is_dir() {
                collect(&path, &rel, files, any_symlink)?;
            } else if metadata.is_file() {
                files.insert(rel, path);
            }
        }
        Ok(())
    }
    let mut files = BTreeMap::new();
    let mut any_symlink = false;
    if stage.is_dir() {
        collect(stage, "", &mut files, &mut any_symlink)?;
    }
    Ok((files, any_symlink))
}

fn read_json(path: &Path, label: &str) -> Result<Value, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{label}: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("{label}: {e}"))
}

fn parent_posix(rel: &str) -> Option<&str> {
    rel.rsplit_once('/').map(|(parent, _)| parent)
}

fn suffix_of(name: &str) -> &str {
    let last = name.rsplit('/').next().unwrap_or(name);
    match last.rfind('.') {
        Some(dot) if dot > 0 => &last[dot..],
        _ => "",
    }
}

/// Validate a prepared stage directory against its manifest and expected inputs.
/// Returns the number of manifest file entries, as the Python implementation did.
pub fn validate_stage(stage: &Path, expected_inputs: &Value) -> Result<usize, String> {
    let manifest = read_json(&stage.join("MANIFEST.json"), "MANIFEST.json")?;
    let entries = manifest["files"]
        .as_object()
        .ok_or("manifest coverage mismatch: files object missing")?
        .clone();
    let (actual_files, any_symlink) = walk_stage(stage)?;
    if any_symlink {
        return Err("symlink in stage".to_string());
    }
    let actual: BTreeSet<String> = actual_files.keys().cloned().collect();
    let mut wanted: BTreeSet<String> = entries.keys().cloned().collect();
    wanted.insert("MANIFEST.json".to_string());
    if actual != wanted {
        return Err("manifest coverage mismatch".to_string());
    }
    if manifest["inputs"] != *expected_inputs {
        return Err("source/asset input coverage mismatch".to_string());
    }
    let mut total: u64 = 0;
    for (name, record) in &entries {
        safe_name(name)?;
        let data =
            fs::read(stage.join(name)).map_err(|e| format!("hash/size mismatch: {name}: {e}"))?;
        total = total
            .checked_add(data.len() as u64)
            .ok_or("bundle size limit exceeded")?;
        let expected_record = json!({"sha256": crate::sha(&data), "bytes": data.len()});
        if data.len() as u64 > MAX_FILE || record != &expected_record {
            return Err(format!("hash/size mismatch: {name}"));
        }
    }
    if total > MAX_TOTAL {
        return Err("bundle size limit exceeded".to_string());
    }
    let expected_object = expected_inputs
        .as_object()
        .ok_or("source/asset input coverage mismatch: expected inputs object missing")?;
    for (origin, record) in expected_object {
        safe_name(origin)?;
        let dest = record["bundle_path"].as_str();
        let covered = dest.is_some_and(|dest| {
            entries
                .get(dest)
                .is_some_and(|entry| entry["sha256"] == record["sha256"])
        });
        if !covered {
            return Err(format!(
                "required source/asset omitted or altered: {origin}"
            ));
        }
    }
    let ui_data = read_json(&stage.join("data/ui_data.json"), "data/ui_data.json")?;
    for icon in icon_names(&ui_data) {
        safe_name(&icon)?;
        if !entries.contains_key(&format!("assets/icons/{icon}")) {
            return Err(format!("required UI icon missing: {icon}"));
        }
    }
    let coverage = read_json(&stage.join("data/coverage.json"), "data/coverage.json")?;
    let surfaces = coverage["surfaces"]
        .as_object()
        .ok_or("UI surface source omitted: surfaces object missing")?;
    for paths in surfaces.values() {
        let paths = paths
            .as_array()
            .ok_or("UI surface source omitted: surface paths are not a list")?;
        for path in paths {
            let path = path
                .as_str()
                .ok_or("UI surface source omitted: surface path is not text")?;
            if !entries.contains_key(path) {
                return Err(format!("UI surface source omitted: {path}"));
            }
        }
    }
    // All browser resources are relative and present; no network runtime or fetch.
    let mut browser_files: BTreeSet<String> =
        ["index.html", "playground/style.css", "playground/app.js"]
            .iter()
            .map(|name| (*name).to_string())
            .collect();
    for name in entries.keys() {
        if name.starts_with("playground/") && matches!(suffix_of(name), ".css" | ".js") {
            browser_files.insert(name.clone());
        }
    }
    for rel in &browser_files {
        let text = fs::read_to_string(stage.join(rel))
            .map_err(|e| format!("missing/offline-unsafe browser resource: {rel}: {e}"))?;
        if network_regex().is_match(&text) {
            return Err(format!("network API in playground: {rel}"));
        }
        let mut refs: Vec<String> = src_href_regex()
            .captures_iter(&text)
            .filter_map(|capture| capture.get(1).map(|m| m.as_str().to_owned()))
            .collect();
        refs.extend(
            url_regex()
                .captures_iter(&text)
                .filter_map(|capture| capture.get(1).map(|m| m.as_str().to_owned())),
        );
        for reference in refs {
            if reference.starts_with('#') || reference.starts_with("data:") {
                continue;
            }
            safe_name(&reference)?;
            // CSS URLs are stylesheet-relative. DOM src/href assigned by JS, like
            // HTML attributes, resolve against index.html's document URL (".").
            // Producer mutation guard: resolving non-CSS references against the
            // script's own directory instead of "." must fail the document-relative
            // fixture in tests/ui_offline_package.rs.
            let target = if rel.ends_with(".css") {
                match parent_posix(rel) {
                    Some(parent) => format!("{parent}/{reference}"),
                    None => reference.clone(),
                }
            } else {
                reference.clone()
            };
            if !entries.contains_key(&target) {
                return Err(format!("missing/offline-unsafe browser resource: {target}"));
            }
        }
    }
    Ok(entries.len())
}

/// Failure for every ZIP action: production ZIP activation waits for the one
/// qualified T10 shared boundary. No second parser/helper is substituted here.
const ZIP_PENDING: &str = "ZIP activation pending T10 shared archive boundary \
    (packaging/windows/portable/src/archive.rs inspect_zip/read_member/write_zip): \
    production ZIP remains on the retained Python caller until that contract lands";

/// Not activated: see [`ZIP_PENDING`]. Kept as a named, fail-closed stub so
/// dispatch callers get an explicit refusal instead of a substitute parser.
pub fn validate_zip(_path: &Path, _stage: &Path) -> Result<usize, String> {
    Err(ZIP_PENDING.to_string())
}

/// Not activated: see [`ZIP_PENDING`]. Must not create/truncate the output.
pub fn make_zip(_path: &Path, _stage: &Path) -> Result<usize, String> {
    Err(ZIP_PENDING.to_string())
}

pub fn dispatch(request: &Value) -> Result<Value, String> {
    let action = request["action"]
        .as_str()
        .ok_or("ui_offline_package action missing")?;
    let stage = request["stage"].as_str().map(Path::new);
    let zip_path = request["zip"].as_str().map(Path::new);
    Ok(match action {
        "icon_names" => json!({
            "icons": icon_names(&request["value"])
                .into_iter()
                .collect::<Vec<_>>()
        }),
        "validate_stage" => {
            let stage = stage.ok_or("ui_offline_package stage missing")?;
            let files = validate_stage(stage, &request["expected_inputs"])?;
            json!({"files": files})
        }
        "validate_zip" => {
            let stage = stage.ok_or("ui_offline_package stage missing")?;
            let zip_path = zip_path.ok_or("ui_offline_package zip missing")?;
            let members = validate_zip(zip_path, stage)?;
            json!({"members": members})
        }
        "make_zip" => {
            let stage = stage.ok_or("ui_offline_package stage missing")?;
            let zip_path = zip_path.ok_or("ui_offline_package zip missing")?;
            let members = make_zip(zip_path, stage)?;
            json!({"members": members})
        }
        other => return Err(format!("unknown ui_offline_package action: {other}")),
    })
}
