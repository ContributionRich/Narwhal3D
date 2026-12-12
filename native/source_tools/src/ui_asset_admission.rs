//! UI bundle asset/input admission engine.
//!
//! Port of the production symbols in `scripts/build_ui_bundle.py`:
//! `safe_name`, `read_input`, `asset_inventory` and `asset_destination`.
//! Rust owns Git NUL output, path admission, actual fs reads, limits and mapping.
//! Retains the exact limit literals and admitted suffixes from the Python module.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Map, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// Maximum size of a single admitted input (bytes). Exact literal from the Python module.
pub const MAX_FILE: u64 = 16 * 1024 * 1024;
/// Maximum total bundle size (bytes). Exact literal from the Python module.
pub const MAX_TOTAL: u64 = 128 * 1024 * 1024;
/// Authored asset roots, exact literals from the Python module.
pub const ASSET_ROOTS: [&str; 3] = ["narwhal3d/icons", "artwork/icons", "artwork/Logo"];
/// Forbidden path parts, exact literals from the Python module.
pub const FORBIDDEN_PARTS: [&str; 10] = [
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
/// Forbidden suffixes, exact literals from the Python module.
pub const FORBIDDEN_SUFFIXES: [&str; 8] = [
    ".3dm", ".blend", ".blend1", ".dll", ".so", ".exe", ".pyc", ".env",
];
/// Admitted asset suffixes, exact literals from the Python module.
pub const ADMITTED_SUFFIXES: [&str; 7] = [".png", ".svg", ".md", ".ttf", ".otf", ".woff", ".woff2"];

/// Extra authored assets outside the recursive roots, exact literals from the Python module.
const EXTRA_ASSETS: [&str; 2] = [
    "launch/narwhal3d.png",
    "blender_patches/narwhal3d_app_icon.svg",
];

/// Normalize a posix path lexically like `PurePosixPath.as_posix()`: collapse `//`,
/// drop `.` segments, pop on `..`, empty result becomes `.`. Returns None for empty input.
fn normalize_posix(name: &str) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in name.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|p| *p != "..") {
                    parts.pop();
                } else {
                    parts.push("..");
                }
            }
            _ => parts.push(seg),
        }
    }
    let result = parts.join("/");
    if result.is_empty() {
        Some(".".to_string())
    } else {
        Some(result)
    }
}

fn suffix_of(path: &str) -> String {
    let last = path.rsplit('/').next().unwrap_or("");
    match last.rfind('.') {
        Some(i) if i > 0 && i + 1 < last.len() => last[i..].to_string(),
        _ => String::new(),
    }
}

/// Admit a bundle path spelling, returning the normalized posix path or refusing it.
pub fn safe_name(name: &str) -> Result<PathBuf, String> {
    if name.is_empty() || name.contains('\\') || name.contains(':') || name.starts_with('/') {
        return Err(format!("unsafe/excluded bundle path: {name}"));
    }
    let normalized = normalize_posix(name);
    if normalized.as_deref() != Some(name) {
        return Err(format!("unsafe/excluded bundle path: {name}"));
    }
    for part in name.split('/').filter(|s| !s.is_empty()) {
        if part == ".." || part == "." {
            return Err(format!("unsafe/excluded bundle path: {name}"));
        }
        if FORBIDDEN_PARTS.contains(&part) || part == ".env" || part.starts_with(".env.") {
            return Err(format!("unsafe/excluded bundle path: {name}"));
        }
    }
    if let Some(last) = name.rsplit('/').next() {
        if let Some(dot) = last.rfind('.') {
            if dot > 0 && dot + 1 < last.len() {
                let suffix = last[dot..].to_ascii_lowercase();
                if FORBIDDEN_SUFFIXES.contains(&suffix.as_str()) {
                    return Err(format!("unsafe/excluded bundle path: {name}"));
                }
            }
        }
    }
    Ok(PathBuf::from(name))
}

/// Read a single admitted input with symlink, existence and size checks.
pub fn read_input(root: &Path, rel: &str) -> Result<Vec<u8>, String> {
    safe_name(rel)?;
    let p = root.join(rel);

    // Walk from root up to the filesystem root, checking that no ancestor is a symlink.
    // Establishes a validated no-symlink root before joining/reading.
    let mut current = root.as_path();
    loop {
        if current.is_symlink() {
            return Err(format!("symlink input refused: {rel}"));
        }
        if current.parent().is_none() {
            break;
        }
        current = current.parent().unwrap();
    }

    // Walk from p up to root, checking each component for symlinks in the admitted ancestry.
    let mut current = p.as_path();
    loop {
        if current.is_symlink() {
            return Err(format!("symlink input refused: {rel}"));
        }
        if current.parent().is_none() {
            break;
        }
        current = current.parent().unwrap();
    }

    if !p.is_file() {
        return Err(format!("required input missing: {rel}"));
    }
    let metadata = p.metadata().map_err(|e| e.to_string())?;
    if metadata.len() > MAX_FILE {
        return Err(format!("oversized input: {rel}"));
    }
    fs::read(&p).map_err(|e| e.to_string())
}

/// Recursively collect authored asset files under a directory, sorted, refusing symlinks.
fn walk_assets(
    dir: &Path,
    root: &Path,
    assets: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), String> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .map(|r| r.map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let p = entry.path();
        if p.is_symlink() {
            let rel = p
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            return Err(format!("symlink asset refused: {rel}"));
        }
        if p.is_dir() {
            walk_assets(&p, root, assets)?;
        } else if p.is_file() {
            let rel = p
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let suffix = suffix_of(&rel);
            if !ADMITTED_SUFFIXES
                .iter()
                .any(|s| suffix.eq_ignore_ascii_case(s))
            {
                return Err(format!("unreviewed asset type: {rel}"));
            }
            assets.insert(rel.clone(), read_input(root, &rel)?);
        }
    }
    Ok(())
}

/// Inventory every authored asset across the asset roots plus the extra tracked files,
/// then refuse any git-tracked asset absent from the inventory.
pub fn asset_inventory(root: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let mut assets: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for base in ASSET_ROOTS {
        let directory = root.join(base);
        if !directory.is_dir() || directory.is_symlink() {
            return Err(format!("required asset directory missing: {base}"));
        }
        walk_assets(&directory, root, &mut assets)?;
    }
    for rel in EXTRA_ASSETS {
        assets.insert(rel.to_string(), read_input(root, rel)?);
    }
    if root.join(".git").exists() {
        let mut args = vec!["git", "--no-pager", "ls-files", "-z", "--"];
        args.extend(ASSET_ROOTS.iter().copied());
        let output = Command::new("git")
            .args(&args[1..])
            .current_dir(root)
            .output()
            .map_err(|e| format!("git ls-files failed: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "git ls-files failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        for rel in output
            .stdout
            .split(|b| *b == b'\0')
            .filter(|r| !r.is_empty())
        {
            let rel = String::from_utf8_lossy(rel).replace('\\', "/");
            if rel.is_empty() {
                continue;
            }
            if !assets.contains_key(&rel) {
                return Err(format!("tracked asset missing: {rel}"));
            }
        }
    }
    Ok(assets)
}

/// Map an authored asset source path to its bundle destination.
pub fn asset_destination(rel: &str) -> String {
    if let Some(rest) = rel.strip_prefix("narwhal3d/icons/") {
        return format!("assets/icons/{rest}");
    }
    if rel.starts_with("artwork/") {
        return format!("assets/{rel}");
    }
    let name = rel.rsplit('/').next().unwrap_or(rel);
    format!("assets/branding/{name}")
}

/// JSON request/reply boundary for the UI asset admission engine.
pub fn dispatch(request: &Value) -> Result<Value, String> {
    if !request.is_object() {
        return Err("ui_asset_admission request must be an object".to_string());
    }
    let root = match request.get("root") {
        None => PathBuf::from("."),
        Some(Value::String(s)) => PathBuf::from(s),
        Some(_) => return Err("root must be a string".to_string()),
    };
    let kind = request["kind"]
        .as_str()
        .ok_or("kind missing or not a string")?;
    Ok(match kind {
        "safe_name" => {
            let name = request["name"]
                .as_str()
                .ok_or("name missing or not a string")?;
            safe_name(name)?;
            json!({"ok": true})
        }
        "read_input" => {
            let rel = request["rel"]
                .as_str()
                .ok_or("rel missing or not a string")?;
            let data = read_input(&root, rel)?;
            json!({"ok": true, "$bytes": STANDARD.encode(&data)})
        }
        "asset_inventory" => {
            let assets = asset_inventory(&root)?;
            let mut out = Map::new();
            for (rel, data) in assets {
                out.insert(rel, json!({"$bytes": STANDARD.encode(&data)}));
            }
            json!({"ok": true, "assets": Value::Object(out)})
        }
        "asset_destination" => {
            let rel = request["rel"]
                .as_str()
                .ok_or("rel missing or not a string")?;
            json!({"ok": true, "destination": asset_destination(rel)})
        }
        _ => return Err(format!("unknown ui_asset_admission kind: {kind}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_name_admits_relative_assets() {
        for good in [
            "narwhal3d/icons/box.png",
            "artwork/a.svg",
            "artwork/Logo/narwhal.png",
            "x/y/z.md",
        ] {
            safe_name(good).unwrap_or_else(|e| panic!("{good}: {e}"));
        }
    }

    #[test]
    fn safe_name_refuses_unsafe_spellings() {
        for bad in [
            "../escape",
            "/absolute",
            "a/../../escape",
            "a\\\\b",
            "C:/escape",
            "a//b",
            "More_Data/private.png",
            "source/vendor/font.woff2",
            "bug_reports/BUG_REPORTS.md",
            "assets/model.3dm",
            "source/mod.pyc",
            "assets/.env",
            "",
        ] {
            assert!(safe_name(bad).is_err(), "{bad} must be refused");
        }
    }

    #[test]
    fn safe_name_normalizes_dot_segments() {
        assert!(safe_name("a/./b").is_err());
        assert!(safe_name("a/../b").is_err());
        assert!(safe_name("a/..").is_err());
        assert!(safe_name("../a").is_err());
    }

    #[test]
    fn asset_destination_maps_roots() {
        assert_eq!(
            asset_destination("narwhal3d/icons/box.png"),
            "assets/icons/box.png"
        );
        assert_eq!(asset_destination("artwork/a.svg"), "assets/artwork/a.svg");
        assert_eq!(
            asset_destination("launch/narwhal3d.png"),
            "assets/branding/narwhal3d.png"
        );
    }

    #[cfg(unix)]
    #[test]
    fn read_input_refuses_symlink_and_missing() {
        let root = std::env::temp_dir().join(format!("ui-asset-admission-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let safe = root.join("safe.png");
        fs::write(&safe, b"bytes").unwrap();
        let linked = root.join("linked.png");
        std::os::unix::fs::symlink(&safe, &linked).unwrap();
        assert_eq!(read_input(&root, "safe.png").unwrap(), b"bytes");
        assert!(read_input(&root, "linked.png")
            .unwrap_err()
            .contains("symlink"));
        assert!(read_input(&root, "missing.png")
            .unwrap_err()
            .contains("missing"));
        assert!(read_input(&root, "../escape")
            .unwrap_err()
            .contains("unsafe"));
        let _ = fs::remove_dir_all(&root);
    }
}
