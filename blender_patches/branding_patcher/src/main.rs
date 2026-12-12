//! Native Linux/Windows identity patcher (#813).
//!
//! Standalone on purpose, like the other `apply_*.rs` patchers in this
//! directory: build scripts compile it directly with `rustc --edition 2024`
//! with no Cargo dependencies. The bundle is parsed with a strict,
//! duplicate-key-rejecting JSON reader and every record (including the macOS
//! record this tool does not write) is validated before any file is touched:
//! schema 1, the exact record set, strict canonical Base64, each SHA-256
//! digest, and each format check (X11 unsigned-long property array, Windows
//! ICO signature, macOS ICNS header/length).
//!
//! Branch ledger (symbol-level; the Python script is NOT retired as a whole):
//! * Retired on the qualified Linux/Windows path only: the `window_icons`
//!   invocation and the text/icon loop in `apply` of
//!   `apply_narwhal3d_branding.py` (its `main` dispatcher now calls this tool
//!   there, and the Linux/Windows build drivers pass `qualified=True`).
//! * Retained and reachable only off that path (`qualified=False`, e.g. the
//!   macOS build): the Python `apply`/`window_icons` bodies, the macOS
//!   `Info.plist` edit, and the macOS ICNS destination. Those bytes are
//!   never written by this tool.
//!
//! Writes only the owned destinations: `GHOST_IconX11.hh`, `winblender.ico`,
//! the freedesktop `blender.svg`, and the shared identity replacements in
//! `wm_window.cc`, `GHOST_SystemX11.hh`, `GHOST_SystemWayland.cc`,
//! `creator_args.cc` and `wm_init_exit.cc` (exact stock/branded literals and
//! counts preserved from the Python `EDITS` table).
//!
//! Usage: branding_patcher SOURCE [--icon-source PATH] [--bundle PATH] [--check]
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::exit,
};

use source_tools::sha;
use source_tools::strict_json::parse;

const ICON_DEST: &str = "release/freedesktop/icons/scalable/apps/blender.svg";
const X11_DEST: &str = "intern/ghost/intern/GHOST_IconX11.hh";
const WINDOWS_DEST: &str = "release/windows/icons/winblender.ico";
const RECORD_DESTS: [(&str, &str); 3] = [
    ("x11", X11_DEST),
    ("windows", WINDOWS_DEST),
    // Validated below, never written on the qualified Linux/Windows path.
    (
        "macos",
        "release/darwin/Blender.app/Contents/Resources/blender_icon_legacy.icns",
    ),
];
const X11_MARKER: &[u8] = b"static const unsigned long BLENDER_ICONS_WM_X11[]";

// (relative source path, stock text, Narwhal text, expected count); the
// qualified subset of the Python EDITS table, macOS Info.plist excluded.
const EDITS: &[(&str, &str, &str, usize)] = &[
    (
        "source/blender/windowmanager/intern/wm_window.cc",
        "    return \"Blender\";",
        "    return \"Narwhal 3D\";",
        1,
    ),
    (
        "source/blender/windowmanager/intern/wm_window.cc",
        "  win_title.append(fmt::format(\" - Blender {}\", BKE_blender_version_string()));",
        "  win_title.append(\" - Narwhal 3D\");",
        1,
    ),
    (
        "intern/ghost/intern/GHOST_SystemX11.hh",
        "#  define GHOST_X11_RES_NAME \"Blender\"  /* res_name */\n\
         #  define GHOST_X11_RES_CLASS \"Blender\" /* res_class */",
        "#  define GHOST_X11_RES_NAME \"narwhal3d\"  /* res_name */\n\
         #  define GHOST_X11_RES_CLASS \"Narwhal 3D\" /* res_class */",
        1,
    ),
    (
        "intern/ghost/intern/GHOST_SystemWayland.cc",
        "#else\n    \"blender\"\n#endif",
        "#else\n    \"narwhal3d\"\n#endif",
        1,
    ),
    (
        "source/creator/creator_args.cc",
        "printf(\"Blender %s\\n\", BKE_blender_version_string());",
        "printf(\"Narwhal 3D %s\\n\", BKE_blender_version_string());",
        3,
    ),
    (
        "source/creator/creator_args.cc",
        "printf(\"Blender %s (hash %s built %s %s)\\n\",",
        "printf(\"Narwhal 3D %s (hash %s built %s %s)\\n\",",
        1,
    ),
    (
        "source/creator/creator_args.cc",
        "PRINT(\"Blender %s\\n\", BKE_blender_version_string());",
        "PRINT(\"Narwhal 3D %s\\n\", BKE_blender_version_string());",
        1,
    ),
    (
        "source/creator/creator_args.cc",
        "PRINT(\"Usage: blender [args ...] [file] [args ...]\\n\");",
        "PRINT(\"Usage: narwhal3d [args ...] [file] [args ...]\\n\");",
        1,
    ),
    (
        "source/blender/windowmanager/intern/wm_init_exit.cc",
        "    printf(\"\\nBlender quit\\n\");",
        "    printf(\"\\nNarwhal 3D quit\\n\");",
        1,
    ),
];

// ---------------------------------------------------------------- SHA-256
// Use the single-source native SHA-256 from source_tools; no duplicate hash engine.

// ---------------------------------------------------------- strict JSON
// Use the single-source strict JSON parser from source_tools; duplicate keys
// are refused at every object level, and trailing data is rejected.
type JsonValue = serde_json::Value;
fn json_get<'a>(val: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    val.get(key)
}
fn json_as_str(val: &JsonValue) -> Option<&str> {
    val.as_str()
}

// ------------------------------------------------------------ bundle input
fn regular_file(path: &Path, what: &str) -> Result<Vec<u8>, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{what}: {e}"))?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(format!("{what} is not a regular file: {}", path.display()));
    }
    fs::read(path).map_err(|e| format!("{what}: {e}"))
}
fn read_bundle(path: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > 4 * 1024 * 1024 {
        return Err("native window icon bundle is symlinked or oversized".into());
    }
    let raw = fs::read(path).map_err(|e| e.to_string())?;
    let bundle: JsonValue = parse(&raw)?;
    let schema_ok = matches!(
        bundle.get("schema"),
        Some(JsonValue::Number(n)) if n.as_i64() == Some(1) || n.as_f64() == Some(1.0)
    );
    let icons = bundle.get("icons");
    let names: Vec<String> = match icons {
        Some(JsonValue::Object(pairs)) => pairs.iter().map(|(k, _)| k.clone()).collect(),
        _ => Vec::new(),
    };
    let expected: Vec<String> = RECORD_DESTS.iter().map(|(n, _)| n.to_string()).collect();
    if !schema_ok || names.len() != expected.len() || !expected.iter().all(|n| names.contains(n)) {
        return Err("native window icon bundle must contain X11, Windows and macOS".into());
    }
    let mut result = BTreeMap::new();
    for name in expected {
        let record = icons.unwrap().get(&name).unwrap();
        let encoded = record
            .get("base64")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("native {name} icon record has no base64"))?;
        let digest = record
            .get("sha256")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("native {name} icon record has no sha256"))?;
        let data = b64_decode_strict(encoded).map_err(|e| format!("native {name} icon: {e}"))?;
        if sha(&data) != digest {
            return Err(format!("native {name} icon digest mismatch"));
        }
        match name.as_str() {
            "x11" if !data.windows(X11_MARKER.len()).any(|w| w == X11_MARKER) => {
                return Err("native X11 icon has no property array".into())
            }
            "windows" if !data.starts_with(b"\x00\x00\x01\x00") => {
                return Err("native Windows icon is not ICO".into())
            }
            "macos"
                if data.len() < 8
                    || &data[..4] != b"icns"
                    || u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize != data.len() =>
            {
                return Err("native macOS icon is not ICNS".into())
            }
            _ => {}
        }
        result.insert(name, data);
    }
    Ok(result)
}

// b64_value, b64_encode remain as before (base64, not SHA/JSON)
// ------------------------------------------------------------ base64
fn b64_value(b: u8) -> Option<u32> {
    match b {
        b'A'..=b'Z' => Some((b - b'A') as u32),
        b'a'..=b'z' => Some((b - b'a' + 26) as u32),
        b'0'..=b'9' => Some((b - b'0' + 52) as u32),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}
fn b64_encode(data: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let mut buf = [0u8; 3];
        buf[..chunk.len()].copy_from_slice(chunk);
        let n = ((buf[0] as u32) << 16) | ((buf[1] as u32) << 8) | buf[2] as u32;
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { ALPHABET[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { ALPHABET[n as usize & 63] as char } else { '=' });
    }
    out
}
fn b64_decode_strict(text: &str) -> Result<Vec<u8>, String> {
    let bytes = text.as_bytes();
    if bytes.len() % 4 != 0 {
        return Err("invalid base64 length".into());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for (i, chunk) in bytes.chunks(4).enumerate() {
        let last = (i + 1) * 4 == bytes.len();
        let mut vals = [0u32; 4];
        let mut pad = 0usize;
        for (j, &b) in chunk.iter().enumerate() {
            if b == b'=' {
                if !last {
                    return Err("base64 padding before final group".into());
                }
                pad += 1;
            } else {
                if pad > 0 {
                    return Err("base64 data after padding".into());
                }
                vals[j] = b64_value(b).ok_or("invalid base64 character")?;
            }
        }
        if pad > 2 {
            return Err("invalid base64 padding".into());
        }
        let n = (vals[0] << 18) | (vals[1] << 12) | (vals[2] << 6) | vals[3];
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    // Canonical form only: rejects non-zero pad bits Python would also
    // re-encode differently; the shipped bundle is canonical.
    if b64_encode(&out) != text {
        return Err("non-canonical base64".into());
    }
    Ok(out)
}

// ------------------------------------------------------------------ engine
/// Apply the qualified Linux/Windows branding edits under `source`.
/// Validates the whole bundle and computes every output before writing, so
/// a refusal (bad digest, bad anchor, missing destination) changes nothing.
pub fn apply(
    source: &Path,
    icon_source: &Path,
    bundle_path: &Path,
    check: bool,
) -> Result<Vec<String>, String> {
    let icons = read_bundle(bundle_path)?;
    let branded_icon = regular_file(icon_source, "native icon source")?;

    // Refuse an incomplete checkout before applying any source edits.
    let mut owned: Vec<&str> = Vec::new();
    for (rel, _, _, _) in EDITS {
        if !owned.contains(rel) {
            owned.push(rel);
        }
    }
    owned.push(ICON_DEST);
    owned.push(X11_DEST);
    owned.push(WINDOWS_DEST);
    for rel in &owned {
        let path = source.join(rel);
        let meta = fs::symlink_metadata(&path).map_err(|_| {
            if rel.contains("icons") || rel.ends_with(".ico") || rel.ends_with(".svg") || rel.ends_with(".hh") && rel.contains("GHOST_Icon") {
                format!("missing regular native icon destination: {rel}")
            } else {
                format!("missing regular native destination: {rel}")
            }
        })?;
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(format!("missing regular native icon destination: {rel}"));
        }
    }

    let mut plans: Vec<(String, Vec<u8>)> = Vec::new();
    let mut by_path: Vec<(&str, Vec<(&str, &str, usize)>)> = Vec::new();
    for (rel, stock, branded, count) in EDITS {
        match by_path.iter_mut().find(|(r, _)| r == rel) {
            Some((_, list)) => list.push((stock, branded, *count)),
            None => by_path.push((rel, vec![(stock, branded, *count)])),
        }
    }
    for (rel, replacements) in &by_path {
        let path = source.join(rel);
        let original = fs::read_to_string(&path).map_err(|e| format!("{rel}: {e}"))?;
        let mut text = original.clone();
        for (stock, branded, count) in replacements {
            let stock_count = text.matches(stock).count();
            let branded_count = text.matches(branded).count();
            if branded_count == *count && stock_count == 0 {
                continue;
            }
            if branded_count != 0 || stock_count != *count {
                return Err(format!(
                    "{rel}: expected {count} stock or Narwhal anchor(s), found \
                     stock={stock_count}, Narwhal={branded_count}"
                ));
            }
            text = text.replace(stock, branded);
        }
        if text != original {
            plans.push((rel.to_string(), text.into_bytes()));
        }
    }
    // Order mirrors the Python changed list minus the macOS destinations:
    // text edits, the freedesktop SVG, then the X11/Windows native icons.
    let mut binaries: Vec<(&str, Vec<u8>)> = vec![(ICON_DEST, branded_icon)];
    binaries.push((X11_DEST, icons["x11"].clone()));
    binaries.push((WINDOWS_DEST, icons["windows"].clone()));
    for (rel, data) in binaries {
        let current = fs::read(source.join(rel)).map_err(|e| format!("{rel}: {e}"))?;
        if current != data {
            plans.push((rel.to_string(), data));
        }
    }
    if check {
        if let Some((rel, _)) = plans.first() {
            return Err(format!("unapplied branding patch: {rel}"));
        }
        return Ok(Vec::new());
    }
    let mut changed = Vec::new();
    for (rel, data) in &plans {
        fs::write(source.join(rel), data).map_err(|e| format!("{rel}: {e}"))?;
        changed.push(rel.clone());
    }
    Ok(changed)
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut source: Option<PathBuf> = None;
    let mut icon_source: Option<PathBuf> = None;
    let mut bundle: Option<PathBuf> = None;
    let mut check = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--icon-source" => {
                i += 1;
                icon_source = args.get(i).map(PathBuf::from);
            }
            "--bundle" => {
                i += 1;
                bundle = args.get(i).map(PathBuf::from);
            }
            "--check" => check = true,
            other if !other.starts_with("--") && source.is_none() => source = Some(PathBuf::from(other)),
            _ => {
                eprintln!("usage: branding_patcher SOURCE [--icon-source PATH] [--bundle PATH] [--check]");
                exit(2);
            }
        }
        i += 1;
    }
    let Some(source) = source else {
        eprintln!("usage: branding_patcher SOURCE [--icon-source PATH] [--bundle PATH] [--check]");
        exit(2);
    };
    let bundle = bundle.unwrap_or_else(|| match &icon_source {
        Some(icon) => icon.with_file_name("narwhal3d_window_icons.json"),
        None => PathBuf::from("narwhal3d_window_icons.json"),
    });
    let icon_source = icon_source.unwrap_or_else(|| bundle.with_file_name("narwhal3d_app_icon.svg"));
    match apply(&source, &icon_source, &bundle, check) {
        Ok(changed) => {
            if changed.is_empty() {
                println!("Narwhal 3D native branding already applied");
            } else {
                for rel in &changed {
                    println!("patched: {rel}");
                }
            }
            if check {
                println!("branding patch: OK");
            }
        }
        Err(e) => {
            eprintln!("NARWHAL 3D BRANDING PATCH FAILED: {e}");
            exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn tempdir(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = env::temp_dir().join(format!("narwhal-branding-{}-{tag}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn synthetic_icons() -> BTreeMap<String, Vec<u8>> {
        let mut macos = b"icns".to_vec();
        macos.extend_from_slice(&12u32.to_be_bytes());
        macos.extend_from_slice(b"data");
        BTreeMap::from([
            (
                "x11".to_string(),
                b"static const unsigned long BLENDER_ICONS_WM_X11[] = {0x00000020UL};".to_vec(),
            ),
            ("windows".to_string(), b"\x00\x00\x01\x00ico-bytes".to_vec()),
            ("macos".to_string(), macos),
        ])
    }
    fn write_bundle(dir: &Path, icons: &BTreeMap<String, Vec<u8>>) -> PathBuf {
        let records: Vec<String> = icons
            .iter()
            .map(|(name, data)| {
                format!(
                    "\"{name}\":{{\"base64\":\"{}\",\"sha256\":\"{}\"}}",
                    b64_encode(data),
                    sha(data)
                )
            })
            .collect();
        let path = dir.join("narwhal3d_window_icons.json");
        fs::write(&path, format!("{{\"schema\":1,\"icons\":{{{}}}}}", records.join(","))).unwrap();
        path
    }
    fn stock_fixture() -> (PathBuf, PathBuf, PathBuf) {
        let root = tempdir("stock");
        let source = root.join("source");
        let mut files: BTreeMap<&str, String> = BTreeMap::new();
        for (rel, stock, _, count) in EDITS {
            let entry = files.entry(rel).or_default();
            for _ in 0..*count {
                entry.push_str(stock);
                entry.push('\n');
            }
        }
        for (rel, text) in &files {
            let path = source.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
        }
        for rel in [ICON_DEST, X11_DEST, WINDOWS_DEST] {
            let path = source.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"stock").unwrap();
        }
        // Non-target destinations a qualified run must never touch.
        let plist = source.join(RECORD_DESTS[2].1).parent().unwrap().join("../../Info.plist");
        fs::create_dir_all(plist.parent().unwrap()).unwrap();
        fs::write(&plist, b"macos sentinel").unwrap();
        let icns = source.join(RECORD_DESTS[2].1);
        fs::create_dir_all(icns.parent().unwrap()).unwrap();
        fs::write(&icns, b"macos icns sentinel").unwrap();
        let icon = root.join("narwhal3d_app_icon.svg");
        fs::write(&icon, b"<svg>narwhal</svg>").unwrap();
        write_bundle(&root, &synthetic_icons());
        (root, source, icon)
    }
    fn snapshot(source: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(dir: &Path, base: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, base, out);
                } else {
                    out.insert(
                        path.strip_prefix(base).unwrap().to_string_lossy().into_owned(),
                        fs::read(&path).unwrap(),
                    );
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(source, source, &mut out);
        out
    }

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
    #[test]
    fn base64_strictness() {
        assert_eq!(b64_decode_strict("aGVsbG8=").unwrap(), b"hello");
        assert!(b64_decode_strict("aGVs bG8=").is_err());
        assert!(b64_decode_strict("aGVsbG8").is_err());
        assert!(b64_decode_strict("aGVsbG9=").is_err());
    }
    #[test]
    fn duplicate_json_key_refused() {
        assert!(parse(br#"{"a":{"v":1,"v":2}}"#).is_err());
        assert!(parse(br#"{"a":1} trailing"#).is_err());
        assert!(parse(br#"{"a":1}"#).is_ok());
    }
    #[test]
    fn applies_owned_only_and_idempotent() {
        let (root, source, icon) = stock_fixture();
        let bundle = root.join("narwhal3d_window_icons.json");
        let before = snapshot(&source);
        let changed = apply(&source, &icon, &bundle, false).unwrap();
        let expected: Vec<&str> = vec![
            "source/blender/windowmanager/intern/wm_window.cc",
            "intern/ghost/intern/GHOST_SystemX11.hh",
            "intern/ghost/intern/GHOST_SystemWayland.cc",
            "source/creator/creator_args.cc",
            "source/blender/windowmanager/intern/wm_init_exit.cc",
            ICON_DEST,
            X11_DEST,
            WINDOWS_DEST,
        ];
        assert_eq!(changed, expected);
        for (rel, _, branded, count) in EDITS {
            let text = fs::read_to_string(source.join(rel)).unwrap();
            assert_eq!(text.matches(branded).count(), *count, "{rel}");
        }
        // Non-target bytes are exact-preserved.
        for (rel, bytes) in &before {
            if rel.contains("darwin") {
                assert_eq!(&snapshot(&source)[rel], bytes, "{rel}");
            }
        }
        assert_eq!(fs::read(source.join(WINDOWS_DEST)).unwrap(), synthetic_icons()["windows"]);
        assert_eq!(apply(&source, &icon, &bundle, false).unwrap(), Vec::<String>::new());
        assert!(apply(&source, &icon, &bundle, true).is_ok());
        let _ = fs::remove_dir_all(&root);
    }
    #[test]
    fn windows_byte_flip_refuses_before_any_write() {
        // Producer mutation: a modified decoded Windows icon whose bundle
        // digest is stale must fail before every source write.
        let (root, source, icon) = stock_fixture();
        let bundle = root.join("narwhal3d_window_icons.json");
        let mut icons = synthetic_icons();
        icons.get_mut("windows").unwrap()[5] ^= 0xff;
        // Keep the original (now stale) digest in the bundle.
        let stale = sha(&synthetic_icons()["windows"]);
        let records: Vec<String> = icons
            .iter()
            .map(|(name, data)| {
                let digest = if name == "windows" { stale.clone() } else { sha(data) };
                format!("\"{name}\":{{\"base64\":\"{}\",\"sha256\":\"{digest}\"}}", b64_encode(data))
            })
            .collect();
        fs::write(&bundle, format!("{{\"schema\":1,\"icons\":{{{}}}}}", records.join(","))).unwrap();
        let before = snapshot(&source);
        let err = apply(&source, &icon, &bundle, false).unwrap_err();
        assert!(err.contains("windows") && err.contains("digest mismatch"), "{err}");
        assert_eq!(snapshot(&source), before);
        let _ = fs::remove_dir_all(&root);
    }
    #[test]
    fn unwritten_macos_digest_still_refuses_before_writes() {
        let (root, source, icon) = stock_fixture();
        let bundle = root.join("narwhal3d_window_icons.json");
        let text = fs::read_to_string(&bundle).unwrap();
        let bad = text.replace(&sha(&synthetic_icons()["macos"]), &"0".repeat(64));
        fs::write(&bundle, bad).unwrap();
        let before = snapshot(&source);
        let err = apply(&source, &icon, &bundle, false).unwrap_err();
        assert!(err.contains("macos"), "{err}");
        assert_eq!(snapshot(&source), before);
        let _ = fs::remove_dir_all(&root);
    }
}