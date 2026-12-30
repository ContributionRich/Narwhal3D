//! `macos-release assemble|verify`: the experimental macOS `.app` inside a DMG, built
//! entirely on Linux from a cross-built dist (`scripts/cross_build_macos_exact.sh`).
//!
//! assemble: dist -> `Narwhal 3D.app` (Info.plist, PkgInfo, icns, host + dylibs in
//! Contents/MacOS with their `@loader_path` layout kept, BUILD-INFO in Resources) ->
//! ad-hoc bundle signature by the pinned `rcodesign` -> verify -> DMG -> verify the DMG.
//! verify: reads the DMG back with our own reader and checks plist fields, every Mach-O's
//! architecture, signature (page hashes, cdhash in CodeResources, Info.plist and
//! CodeResources bound to the main executable), load commands resolving inside the
//! bundle, and that no host-private path appears anywhere.
//! Not done here (and not claimed): notarization, Developer ID signing, universal binaries.
use crate::macho;
use crate::macos_dmg::{self, Entry, Tree};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

type R<T> = Result<T, String>;

/// OURS: reverse-DNS bundle identifier for the application.
pub const BUNDLE_ID: &str = "org.narwhal3d.app";
pub const APP: &str = "Narwhal 3D.app";
pub const EXECUTABLE: &str = "narwhal-host";
pub const ICON: &str = "narwhal3d";
/// apple-codesign 0.29.0 x86_64-unknown-linux-musl `rcodesign` (release tarball sha256
/// dbe85cedd8ee4217b64e9a0e4c2aef92ab8bcaaa41f20bde99781ff02e600002).
pub const RCODESIGN_SHA256: &str =
    "dab9a7465f96aba3c81e793775510f745b91a46b6418e89f7317b5d8fc7bcea2";
/// Every dist file the app needs; the load-command check proves the dylib set is closed.
pub const DIST_REQUIRED: [&str; 12] = [
    "narwhal-host",
    "narwhal-converter-supervisor",
    "libnarwhal_geometry_core.dylib",
    "occt/libTKernel.dylib",
    HELPERS[0],
    HELPERS[1],
    HELPERS[2],
    HELPERS[3],
    HELPERS[4],
    HELPERS[5],
    HELPERS[6],
    HELPERS[7],
];
/// Helper programs the host finds beside itself in `Contents/MacOS`
/// (`narwhal_host::packaged::sibling`), as the Linux AppImage ships them.
/// MEASURED (0.5.0 DMGs): none were shipped, so Library, TracePicture, the welcome window
/// and the document core reported "unavailable" on macOS. `pdfinfo`/`pdftoppm` are the
/// PDF Picture renderer, built statically from `packaging/macos-pdf.lock` sources.
pub const HELPERS: [&str; 8] = [
    crate::release_common::HOST_HELPERS[0],
    crate::release_common::HOST_HELPERS[1],
    crate::release_common::HOST_HELPERS[2],
    crate::release_common::HOST_HELPERS[3],
    crate::release_common::HOST_HELPERS[4],
    crate::release_common::HOST_HELPERS[5],
    "pdfinfo",
    "pdftoppm",
];
/// License texts of the PDF renderer, required beside it in `Contents/Resources`.
pub const PDF_LICENSES: [&str; 2] = ["pdf-licenses/poppler-COPYING", "pdf-licenses/SOURCES.lock"];
/// Data folders the host reads at run time, under `Contents/Resources` (the host looks
/// for `Resources/narwhal3d/icons` beside its `MacOS` folder, `narwhal_host::packaged`).
/// MEASURED (0.5.0 DMGs): a bundle without the icon folder drew every toolbar button
/// without its icon, so verify refuses one that is missing or holds no PNG.
pub const RESOURCE_DATA: [&str; 1] = ["narwhal3d/icons"];
const SYSTEM_PREFIXES: [&str; 2] = ["/usr/lib/", "/System/Library/"];
/// Host-private path markers refused in every bundle byte (`--forbid` adds more, and the
/// assembling user's HOME is always added). Container build roots such as `/work/out` are
/// not host paths and are allowed.
pub const FORBIDDEN_MARKERS: [&str; 7] = [
    "/Users/",
    "nw-offload",
    "/.cache/",
    "/osxcross",
    "/.cargo/",
    "/.rustup/",
    "/work/private",
];

// ---- property lists ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Plist {
    Dict(BTreeMap<String, Plist>),
    Array(Vec<Plist>),
    String(String),
    Data(String),
    Bool(bool),
    Integer(i64),
    Real(f64),
    Date(String),
}

impl Plist {
    pub fn get(&self, key: &str) -> Option<&Plist> {
        match self {
            Plist::Dict(d) => d.get(key),
            _ => None,
        }
    }
    pub fn array(&self) -> Option<&Vec<Plist>> {
        match self {
            Plist::Array(a) => Some(a),
            _ => None,
        }
    }
    pub fn str(&self) -> Option<&str> {
        match self {
            Plist::String(s) => Some(s),
            _ => None,
        }
    }
    /// Base64 text of a `<data>` element, whitespace removed.
    pub fn data(&self) -> Option<String> {
        match self {
            Plist::Data(s) => Some(s.chars().filter(|c| !c.is_whitespace()).collect()),
            _ => None,
        }
    }
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}
fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Parse an XML property list (the subset Apple tools write: dict, array, key, string,
/// data, integer, true, false).
pub fn plist_parse(xml: &str) -> R<Plist> {
    let mut toks = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find('<') {
        let text = &rest[..i];
        if !text.trim().is_empty() {
            toks.push((false, text.to_string()));
        }
        let j = rest[i..].find('>').ok_or("unterminated tag")? + i;
        let tag = &rest[i + 1..j];
        if !(tag.starts_with('?') || tag.starts_with('!')) {
            toks.push((true, tag.trim().to_string()));
        }
        rest = &rest[j + 1..];
    }
    let mut pos = 0usize;
    fn value(t: &[(bool, String)], pos: &mut usize, depth: usize) -> R<Plist> {
        if depth > 64 {
            return Err("plist nested too deeply".into());
        }
        let (is_tag, tag) = t.get(*pos).ok_or("plist ended early")?.clone();
        *pos += 1;
        if !is_tag {
            return Err(format!("unexpected text {tag:?}"));
        }
        let text = |pos: &mut usize, name: &str| -> R<String> {
            let mut s = String::new();
            if let Some((false, x)) = t.get(*pos) {
                s = unescape(x);
                *pos += 1;
            }
            match t.get(*pos) {
                Some((true, c)) if c == &format!("/{name}") => {
                    *pos += 1;
                    Ok(s)
                }
                _ => Err(format!("<{name}> not closed")),
            }
        };
        match tag.as_str() {
            "true/" => Ok(Plist::Bool(true)),
            "false/" => Ok(Plist::Bool(false)),
            "string/" => Ok(Plist::String(String::new())),
            "dict/" => Ok(Plist::Dict(BTreeMap::new())),
            "array/" => Ok(Plist::Array(Vec::new())),
            "string" => Ok(Plist::String(text(pos, "string")?)),
            "data" => Ok(Plist::Data(text(pos, "data")?)),
            "integer" => text(pos, "integer")?
                .trim()
                .parse()
                .map(Plist::Integer)
                .map_err(|_| "bad integer".into()),
            "real" => text(pos, "real")?
                .trim()
                .parse()
                .map(Plist::Real)
                .map_err(|_| "bad real".into()),
            "date" => Ok(Plist::Date(text(pos, "date")?)),
            "array" => {
                let mut a = Vec::new();
                while t.get(*pos).map(|x| x.1.as_str()) != Some("/array") {
                    a.push(value(t, pos, depth + 1)?);
                }
                *pos += 1;
                Ok(Plist::Array(a))
            }
            "dict" => {
                let mut d = BTreeMap::new();
                while t.get(*pos).map(|x| x.1.as_str()) != Some("/dict") {
                    if t.get(*pos).map(|x| x.1.as_str()) != Some("key") {
                        return Err("dict entry without <key>".into());
                    }
                    *pos += 1;
                    let k = text(pos, "key")?;
                    let v = value(t, pos, depth + 1)?;
                    if d.insert(k.clone(), v).is_some() {
                        return Err(format!("duplicate plist key {k:?}"));
                    }
                }
                *pos += 1;
                Ok(Plist::Dict(d))
            }
            other => Err(format!("unsupported plist element <{other}>")),
        }
    }
    match toks.get(pos) {
        Some((true, t)) if t.starts_with("plist") => pos += 1,
        _ => return Err("not a plist".into()),
    }
    let v = value(&toks, &mut pos, 0)?;
    if toks.get(pos).map(|x| x.1.as_str()) != Some("/plist") {
        return Err("trailing content after the plist value".into());
    }
    Ok(v)
}

/// `0.5.0-rc1` -> `0.5.0`: CFBundle versions are numeric only.
pub fn bundle_version(version: &str) -> R<String> {
    let core = version.split('-').next().unwrap_or("");
    let parts: Vec<_> = core.split('.').collect();
    if parts.len() != 3
        || !parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(format!(
            "version {version:?} has no numeric major.minor.patch"
        ));
    }
    Ok(core.to_string())
}

pub fn info_plist(version: &str, minimum_system: &str) -> R<String> {
    let short = bundle_version(version)?;
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n");
    let strings = [
        ("CFBundleDevelopmentRegion", "en"),
        ("CFBundleDisplayName", "Narwhal 3D"),
        ("CFBundleExecutable", EXECUTABLE),
        (
            "CFBundleGetInfoString",
            &format!("Narwhal 3D {version} (experimental macOS build)"),
        ),
        ("CFBundleIconFile", ICON),
        ("CFBundleIdentifier", BUNDLE_ID),
        ("CFBundleInfoDictionaryVersion", "6.0"),
        ("CFBundleName", "Narwhal 3D"),
        ("CFBundlePackageType", "APPL"),
        ("CFBundleShortVersionString", &short),
        ("CFBundleSignature", "????"),
        ("CFBundleVersion", &short),
        (
            "LSApplicationCategoryType",
            "public.app-category.graphics-design",
        ),
        ("LSMinimumSystemVersion", minimum_system),
        (
            "NSHumanReadableCopyright",
            "Narwhal 3D is free software: GPL-3.0-or-later",
        ),
    ];
    for (k, v) in strings {
        s.push_str(&format!(
            "\t<key>{k}</key>\n\t<string>{}</string>\n",
            escape(v)
        ));
    }
    s.push_str("\t<key>NSHighResolutionCapable</key>\n\t<true/>\n</dict>\n</plist>\n");
    Ok(s)
}

/// An `.icns` holding one 256x256 PNG (`ic08`).
pub fn icns(png: &[u8]) -> R<Vec<u8>> {
    if png.len() < 24 || &png[..8] != b"\x89PNG\r\n\x1a\n" || &png[12..16] != b"IHDR" {
        return Err("icon is not a PNG".into());
    }
    let (w, h) = (
        u32::from_be_bytes(png[16..20].try_into().unwrap()),
        u32::from_be_bytes(png[20..24].try_into().unwrap()),
    );
    if (w, h) != (256, 256) {
        return Err(format!("icon must be 256x256, got {w}x{h}"));
    }
    let mut v = b"icns".to_vec();
    v.extend(((16 + png.len()) as u32).to_be_bytes());
    v.extend(b"ic08");
    v.extend(((8 + png.len()) as u32).to_be_bytes());
    v.extend(png);
    Ok(v)
}

fn check_icns(d: &[u8]) -> R<()> {
    if d.len() < 16
        || &d[..4] != b"icns"
        || u32::from_be_bytes(d[4..8].try_into().unwrap()) as usize != d.len()
    {
        return Err("Resources/narwhal3d.icns is not a well-formed icns".into());
    }
    let mut o = 8;
    let mut png = false;
    while o + 8 <= d.len() {
        let n = u32::from_be_bytes(d[o + 4..o + 8].try_into().unwrap()) as usize;
        if n < 8 || o + n > d.len() {
            return Err("icns entry out of range".into());
        }
        png |= d[o + 8..o + n].starts_with(b"\x89PNG");
        o += n;
    }
    if !png {
        return Err("icns has no PNG image".into());
    }
    Ok(())
}

// ---- verification ------------------------------------------------------------------------

fn sha256(d: &[u8]) -> Vec<u8> {
    Sha256::digest(d).to_vec()
}
fn b64(d: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(d)
}

/// Normalize `a/b/../c` inside the tree; None if it climbs out.
fn normalize(path: &str) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for c in path.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                out.pop()?;
            }
            c => out.push(c),
        }
    }
    Some(out.join("/"))
}

/// The release manifest the welcome reads for "Installed version" (welcome
/// `application_root`): `Contents/Resources/packaging/release-manifest.json`.
pub const MANIFEST: &str = "packaging/release-manifest.json";

/// `{"identity":{"version":V,"source_revision":R}}`, R from BUILD-INFO's `source` line.
pub fn release_manifest(version: &str, build_info: &str) -> R<String> {
    let revision = build_info
        .lines()
        .find_map(|l| l.strip_prefix("source "))
        .ok_or("BUILD-INFO has no source line")?
        .trim();
    Ok(format!(
        "{}\n",
        serde_json::json!({"identity": {"version": version, "source_revision": revision}})
    ))
}

fn deployment_target(build_info: &str) -> R<(String, String)> {
    let line = build_info
        .lines()
        .find(|l| l.starts_with("target "))
        .ok_or("BUILD-INFO has no target line")?;
    let f: Vec<_> = line.split_whitespace().collect();
    match f.as_slice() {
        ["target", triple, "deployment", v] => Ok((triple.to_string(), v.to_string())),
        _ => Err(format!("unreadable BUILD-INFO target line {line:?}")),
    }
}

fn arch_triple(arch: &str) -> R<(&'static str, u32)> {
    match arch {
        "arm64" => Ok(("aarch64-apple-darwin", macho::CPU_ARM64)),
        "x86_64" => Ok(("x86_64-apple-darwin", macho::CPU_X86_64)),
        _ => Err(format!(
            "unsupported macOS architecture {arch:?} (arm64 or x86_64)"
        )),
    }
}

/// Verify a bundle held as a tree whose paths start with `Narwhal 3D.app/`.
pub fn verify_app(tree: &Tree, arch: &str, version: &str, forbid: &[String]) -> R<Vec<String>> {
    let (triple, cpu) = arch_triple(arch)?;
    let c = format!("{APP}/Contents");
    let file = |rel: &str| -> R<&Vec<u8>> {
        match tree.get(&format!("{c}/{rel}")) {
            Some(Entry::File { data, .. }) => Ok(data),
            _ => Err(format!("missing Contents/{rel}")),
        }
    };
    let mut report = Vec::new();
    let info_bytes = file("Info.plist")?;
    let info = plist_parse(std::str::from_utf8(info_bytes).map_err(|_| "Info.plist not UTF-8")?)?;
    let field = |k: &str| info.get(k).and_then(Plist::str).unwrap_or("").to_string();
    let build_info = String::from_utf8_lossy(file("Resources/BUILD-INFO")?).to_string();
    let (built_for, deployment) = deployment_target(&build_info)?;
    if built_for != triple {
        return Err(format!("BUILD-INFO target {built_for} is not {triple}"));
    }
    let short = bundle_version(version)?;
    for (k, want) in [
        ("CFBundleIdentifier", BUNDLE_ID),
        ("CFBundleExecutable", EXECUTABLE),
        ("CFBundlePackageType", "APPL"),
        ("CFBundleIconFile", ICON),
        ("CFBundleShortVersionString", &short),
        ("CFBundleVersion", &short),
        ("LSMinimumSystemVersion", &deployment),
        ("CFBundleName", "Narwhal 3D"),
    ] {
        if field(k) != want {
            return Err(format!(
                "Info.plist {k} is {:?}, expected {want:?}",
                field(k)
            ));
        }
    }
    if !field("CFBundleGetInfoString").contains(version) {
        return Err("Info.plist CFBundleGetInfoString does not carry the release version".into());
    }
    if info.get("NSHighResolutionCapable") != Some(&Plist::Bool(true)) {
        return Err("Info.plist NSHighResolutionCapable is not true".into());
    }
    if file("PkgInfo")?.as_slice() != b"APPL????" {
        return Err("PkgInfo is not APPL????".into());
    }
    check_icns(file(&format!("Resources/{ICON}.icns"))?)?;
    let mut data_files = 0;
    for dir in RESOURCE_DATA {
        let prefix = format!("{c}/Resources/{dir}/");
        let mut pngs = 0;
        for (path, e) in tree.range(prefix.clone()..) {
            if !path.starts_with(&prefix) {
                break;
            }
            if let Entry::File { data, .. } = e {
                data_files += 1;
                if path.ends_with(".png") {
                    if !data.starts_with(b"\x89PNG\r\n\x1a\n") {
                        return Err(format!("{path}: not a PNG"));
                    }
                    pngs += 1;
                }
            }
        }
        if pngs == 0 {
            return Err(format!(
                "Contents/Resources/{dir} is missing or holds no PNG (toolbar icons)"
            ));
        }
    }
    for h in HELPERS {
        match tree.get(&format!("{c}/MacOS/{h}")) {
            Some(Entry::File { data, .. }) if macho::is_macho(data) => {}
            _ => return Err(format!("missing helper program Contents/MacOS/{h}")),
        }
    }
    for l in PDF_LICENSES {
        file(&format!("Resources/{l}"))?;
    }
    if file(&format!("Resources/{MANIFEST}"))?.as_slice()
        != release_manifest(version, &build_info)?.as_bytes()
    {
        return Err(format!(
            "Contents/Resources/{MANIFEST} does not name {version} and the BUILD-INFO source"
        ));
    }
    let resources_bytes = file("_CodeSignature/CodeResources")?;
    let resources =
        plist_parse(std::str::from_utf8(resources_bytes).map_err(|_| "CodeResources not UTF-8")?)?;
    let files2 = match resources.get("files2") {
        Some(Plist::Dict(d)) => d,
        _ => return Err("CodeResources has no files2".into()),
    };
    let main = format!("{c}/MacOS/{EXECUTABLE}");
    match tree.get(&main) {
        Some(Entry::File { data, .. }) => {
            if !crate::release_common::contains(
                data,
                crate::release_common::HOST_BUILD_FEATURES_MARKER,
            ) {
                return Err(format!("{main} is not an exact + dialogs release build"));
            }
            crate::release_common::check_host_geometry_core(data, &main)?;
        }
        _ => return Err(format!("missing {main}")),
    }
    let mut machos = 0;
    let mut sealed = 0;
    for (path, entry) in tree {
        if path != APP && !path.starts_with(&format!("{APP}/")) {
            return Err(format!("{path} is outside the app bundle"));
        }
        let data = match entry {
            Entry::Symlink { target } => {
                return Err(format!("{path}: symlink to {target} inside the bundle"))
            }
            Entry::Dir { mode } => {
                if *mode != 0o755 {
                    return Err(format!("{path}: directory mode {mode:o}"));
                }
                continue;
            }
            Entry::File { data, mode } => {
                let want = if macho::is_macho(data) { 0o755 } else { 0o644 };
                if *mode != want {
                    return Err(format!("{path}: mode {mode:o}, expected {want:o}"));
                }
                data
            }
        };
        for m in forbid {
            if !m.is_empty() && crate::release_common::contains(data, m.as_bytes()) {
                return Err(format!("{path}: contains the host path marker {m:?}"));
            }
        }
        let rel = path
            .strip_prefix(&format!("{c}/"))
            .ok_or_else(|| format!("{path} is not under Contents"))?;
        if !macho::is_macho(data) {
            // Info.plist and CodeResources are bound by the main executable; PkgInfo is
            // omitted by the standard seal rules (its content is checked above)
            if matches!(
                rel,
                "Info.plist" | "_CodeSignature/CodeResources" | "PkgInfo"
            ) {
                continue;
            }
            let want = files2
                .get(rel)
                .and_then(|e| e.get("hash2"))
                .and_then(Plist::data);
            if want.as_deref() != Some(b64(&sha256(data)).as_str()) {
                return Err(format!(
                    "{rel}: not sealed by CodeResources (hash2 missing or wrong)"
                ));
            }
            sealed += 1;
            continue;
        }
        machos += 1;
        let slices = macho::parse(data).map_err(|e| format!("{rel}: {e}"))?;
        if slices.len() != 1 || slices[0].cpu != cpu {
            return Err(format!(
                "{rel}: architectures {:?}, expected {arch} only",
                slices
                    .iter()
                    .map(|s| macho::cpu_name(s.cpu))
                    .collect::<Vec<_>>()
            ));
        }
        let s = &slices[0];
        let sig = s
            .signature
            .as_ref()
            .ok_or_else(|| format!("{rel}: no code signature"))?;
        if let Some(id) = &s.id {
            let name = rel.rsplit('/').next().unwrap();
            if id != &format!("@rpath/{name}") {
                return Err(format!("{rel}: install name {id}, expected @rpath/{name}"));
            }
        }
        let dir = path.rsplit_once('/').map(|x| x.0).unwrap_or("");
        let exe_dir = format!("{c}/MacOS");
        let expand = |p: &str| -> Option<String> {
            if let Some(r) = p.strip_prefix("@loader_path") {
                normalize(&format!("{dir}/{r}"))
            } else if let Some(r) = p.strip_prefix("@executable_path") {
                normalize(&format!("{exe_dir}/{r}"))
            } else {
                None
            }
        };
        let inside = |p: &str| {
            p.starts_with(&format!("{c}/")) && matches!(tree.get(p), Some(Entry::File { .. }))
        };
        let mut rpath_dirs = Vec::new();
        for rp in &s.rpaths {
            let d = expand(rp)
                .filter(|d| d.starts_with(&c))
                .ok_or_else(|| format!("{rel}: rpath {rp} is not bundle-relative"))?;
            rpath_dirs.push(d);
        }
        for dep in &s.deps {
            if Some(dep) == s.id.as_ref() || SYSTEM_PREFIXES.iter().any(|p| dep.starts_with(p)) {
                continue;
            }
            let ok = if let Some(name) = dep.strip_prefix("@rpath/") {
                rpath_dirs
                    .iter()
                    .any(|d| normalize(&format!("{d}/{name}")).is_some_and(|p| inside(&p)))
            } else {
                expand(dep).is_some_and(|p| inside(&p))
            };
            if !ok {
                return Err(format!(
                    "{rel}: dependency {dep} does not resolve inside the bundle"
                ));
            }
        }
        if *path == main {
            if sig.identifier != BUNDLE_ID {
                return Err(format!(
                    "{rel}: signed as {:?}, expected {BUNDLE_ID}",
                    sig.identifier
                ));
            }
            let slot = |n: u32| {
                sig.special
                    .iter()
                    .find(|(k, _)| *k == n)
                    .map(|(_, h)| h.clone())
            };
            if slot(1) != Some(sha256(info_bytes)) {
                return Err("main executable signature does not bind this Info.plist".into());
            }
            if slot(3) != Some(sha256(resources_bytes)) {
                return Err("main executable signature does not bind this CodeResources".into());
            }
        } else {
            let want = files2
                .get(rel)
                .and_then(|e| e.get("cdhash"))
                .and_then(Plist::data);
            if want.as_deref() != Some(b64(&sig.cdhash).as_str()) {
                return Err(format!("{rel}: cdhash not sealed by CodeResources"));
            }
            sealed += 1;
        }
    }
    for k in files2.keys() {
        if !tree.contains_key(&format!("{c}/{k}")) {
            return Err(format!(
                "CodeResources seals {k}, which is not in the bundle"
            ));
        }
    }
    if !matches!(tree.get(&main), Some(Entry::File { .. })) {
        return Err(format!(
            "missing main executable Contents/MacOS/{EXECUTABLE}"
        ));
    }
    report.push(format!(
        "{machos} Mach-O ({arch}), all signed, load commands resolve inside the bundle"
    ));
    report.push(format!("{sealed} nested files sealed by CodeResources; Info.plist and CodeResources bound to the main executable"));
    report.push(format!("helpers beside the host: {}", HELPERS.join(", ")));
    report.push(format!(
        "{data_files} data files in Contents/Resources/{}",
        RESOURCE_DATA.join(", ")
    ));
    report.push(format!(
        "Info.plist {BUNDLE_ID} {short}, minimum macOS {deployment}; no host path markers"
    ));
    Ok(report)
}

/// Verify a DMG: UDIF checksums, Rock Ridge ISO, exactly the app plus the Applications
/// link at the top, then [`verify_app`].
pub fn verify_dmg(dmg: &[u8], arch: &str, version: &str, forbid: &[String]) -> R<Vec<String>> {
    let raw = macos_dmg::read_udif(dmg)?;
    let (volume, mut tree) = macos_dmg::read_iso(&raw)?;
    if volume != volume_id(version) {
        return Err(format!(
            "volume id {volume:?}, expected {:?}",
            volume_id(version)
        ));
    }
    match tree.remove("Applications") {
        Some(Entry::Symlink { target }) if target == "/Applications" => {}
        other => {
            return Err(format!(
                "top-level Applications link missing or wrong: {other:?}"
            ))
        }
    }
    let mut report = verify_app(&tree, arch, version, forbid)?;
    report.insert(
        0,
        format!("DMG: UDIF zlib, CRC32 verified, ISO 9660 + Rock Ridge volume {volume}"),
    );
    Ok(report)
}

pub fn volume_id(version: &str) -> String {
    format!(
        "NARWHAL_3D_{}",
        version.to_ascii_uppercase().replace(['.', '-'], "_")
    )
    .chars()
    .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
    .take(32)
    .collect()
}

pub fn dmg_name(version: &str, arch: &str) -> String {
    format!("Narwhal_3D-{version}-macOS-{arch}.dmg")
}

fn default_forbid(extra: &[String]) -> Vec<String> {
    let mut v: Vec<String> = FORBIDDEN_MARKERS.iter().map(|s| s.to_string()).collect();
    if let Ok(h) = std::env::var("HOME") {
        if h.len() > 1 {
            v.push(format!("{}/", h.trim_end_matches('/')));
        }
    }
    v.extend(extra.iter().cloned());
    v
}

// ---- assembly ----------------------------------------------------------------------------

/// Read a directory into a tree rooted at `prefix`.
pub fn read_tree(root: &Path, prefix: &str, tree: &mut Tree) -> R<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut entries: Vec<_> = fs::read_dir(root)
        .map_err(|e| format!("{}: {e}", root.display()))?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e
            .file_name()
            .into_string()
            .map_err(|_| "non-UTF-8 file name")?;
        let path = format!("{prefix}/{name}");
        let meta = fs::symlink_metadata(e.path()).map_err(|e| e.to_string())?;
        let mode = meta.permissions().mode() & 0o7777;
        if meta.is_symlink() {
            let t = fs::read_link(e.path()).map_err(|e| e.to_string())?;
            tree.insert(
                path,
                Entry::Symlink {
                    target: t.to_string_lossy().into(),
                },
            );
        } else if meta.is_dir() {
            tree.insert(path.clone(), Entry::Dir { mode });
            read_tree(&e.path(), &path, tree)?;
        } else {
            tree.insert(
                path,
                Entry::File {
                    mode,
                    data: fs::read(e.path()).map_err(|e| e.to_string())?,
                },
            );
        }
    }
    Ok(())
}

fn write(p: &Path, d: &[u8], mode: u32) -> R<()> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(p, d).map_err(|e| format!("{}: {e}", p.display()))?;
    fs::set_permissions(p, fs::Permissions::from_mode(mode)).map_err(|e| e.to_string())
}

/// Lay out the unsigned bundle at `app` from `dist`.
pub fn stage_app(
    dist: &Path,
    arch: &str,
    version: &str,
    icon_png: &[u8],
    data_root: &Path,
    app: &Path,
) -> R<()> {
    use std::os::unix::fs::PermissionsExt;
    let (triple, _) = arch_triple(arch)?;
    for f in DIST_REQUIRED {
        if !crate::release_common::is_regular(&dist.join(f)) {
            return Err(format!("dist lacks {f}"));
        }
    }
    let build_info =
        fs::read_to_string(dist.join("BUILD-INFO")).map_err(|e| format!("dist BUILD-INFO: {e}"))?;
    let (built_for, deployment) = deployment_target(&build_info)?;
    if built_for != triple {
        return Err(format!("dist was built for {built_for}, not {triple}"));
    }
    if app.exists() {
        fs::remove_dir_all(app).map_err(|e| e.to_string())?;
    }
    let c = app.join("Contents");
    let mut files = Tree::new();
    read_tree(dist, "", &mut files)?;
    for (rel, e) in &files {
        let rel = &rel[1..];
        match e {
            Entry::Symlink { .. } => return Err(format!("dist/{rel} is a symlink")),
            Entry::Dir { .. } => {}
            Entry::File { data, .. } if rel == "BUILD-INFO" => {
                write(&c.join("Resources/BUILD-INFO"), data, 0o644)?
            }
            Entry::File { data, .. } if rel.starts_with("Resources/") && !macho::is_macho(data) => {
                write(&c.join(rel), data, 0o644)?
            }
            Entry::File { data, .. } if macho::is_macho(data) => {
                write(&c.join("MacOS").join(rel), data, 0o755)?
            }
            Entry::File { .. } => return Err(format!("dist/{rel} is not a Mach-O file")),
        }
    }
    write(
        &c.join("Info.plist"),
        info_plist(version, &deployment)?.as_bytes(),
        0o644,
    )?;
    write(&c.join("PkgInfo"), b"APPL????", 0o644)?;
    write(
        &c.join(format!("Resources/{MANIFEST}")),
        release_manifest(version, &build_info)?.as_bytes(),
        0o644,
    )?;
    write(
        &c.join(format!("Resources/{ICON}.icns")),
        &icns(icon_png)?,
        0o644,
    )?;
    for dir in RESOURCE_DATA {
        let src = data_root.join(dir);
        let mut t = Tree::new();
        read_tree(&src, "", &mut t).map_err(|e| format!("{}: {e}", src.display()))?;
        let mut n = 0;
        for (rel, e) in &t {
            match e {
                Entry::Symlink { .. } => return Err(format!("{dir}{rel} is a symlink")),
                Entry::Dir { .. } => {}
                Entry::File { data, .. } => {
                    write(&c.join("Resources").join(dir).join(&rel[1..]), data, 0o644)?;
                    n += 1;
                }
            }
        }
        if n == 0 {
            return Err(format!("{} is empty", src.display()));
        }
    }
    let mut dirs = vec![app.to_path_buf()];
    while let Some(d) = dirs.pop() {
        fs::set_permissions(&d, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
        for e in fs::read_dir(&d).map_err(|e| e.to_string())? {
            let p = e.map_err(|e| e.to_string())?.path();
            if p.is_dir() {
                dirs.push(p);
            }
        }
    }
    Ok(())
}

fn rcodesign_sign(rcodesign: &Path, app: &Path) -> R<()> {
    let bin = fs::read(rcodesign).map_err(|e| format!("{}: {e}", rcodesign.display()))?;
    let got = sha256(&bin)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    if got != RCODESIGN_SHA256 {
        return Err(format!(
            "{} is not the pinned rcodesign 0.29.0 (sha256 {got})",
            rcodesign.display()
        ));
    }
    let out = std::process::Command::new(rcodesign)
        .arg("sign")
        .arg(app)
        .output()
        .map_err(|e| format!("rcodesign: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "rcodesign sign failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(())
}

pub struct Assembly {
    pub dist: PathBuf,
    pub arch: String,
    pub version: String,
    pub rcodesign: PathBuf,
    pub icon: PathBuf,
    /// Root holding every [`RESOURCE_DATA`] folder (the source checkout).
    pub data_root: PathBuf,
    pub out: PathBuf,
    pub epoch: i64,
    pub forbid: Vec<String>,
}

pub fn assemble(a: &Assembly) -> R<(PathBuf, Vec<String>)> {
    crate::release_common::validate_preview_version(&a.version)?;
    let icon = fs::read(&a.icon).map_err(|e| format!("{}: {e}", a.icon.display()))?;
    let stage = a.out.join(format!("stage-{}", a.arch));
    let app = stage.join(APP);
    stage_app(&a.dist, &a.arch, &a.version, &icon, &a.data_root, &app)?;
    rcodesign_sign(&a.rcodesign, &app)?;
    let forbid = default_forbid(&a.forbid);
    let mut tree = Tree::new();
    tree.insert(APP.into(), Entry::Dir { mode: 0o755 });
    read_tree(&app, APP, &mut tree)?;
    verify_app(&tree, &a.arch, &a.version, &forbid).map_err(|e| format!("signed bundle: {e}"))?;
    tree.insert(
        "Applications".into(),
        Entry::Symlink {
            target: "/Applications".into(),
        },
    );
    let iso = macos_dmg::iso_image(&tree, &volume_id(&a.version), a.epoch)?;
    let dmg = macos_dmg::udif(&iso, "Narwhal 3D")?;
    let report = verify_dmg(&dmg, &a.arch, &a.version, &forbid)?;
    let path = a.out.join(dmg_name(&a.version, &a.arch));
    write(&path, &dmg, 0o644)?;
    let hex = sha256(&dmg)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    fs::write(
        a.out
            .join(format!("{}.sha256", dmg_name(&a.version, &a.arch))),
        format!("{hex}  {}\n", dmg_name(&a.version, &a.arch)),
    )
    .map_err(|e| e.to_string())?;
    fs::remove_dir_all(&stage).map_err(|e| e.to_string())?;
    Ok((path, report))
}

const USAGE: &str = "usage:\n  macos-release assemble --dist DIR --arch arm64|x86_64 --version V --rcodesign PATH --out DIR [--icon PNG] [--data-root DIR] [--epoch SECONDS] [--forbid TEXT]...\n  macos-release verify --dmg FILE --arch arm64|x86_64 --version V [--forbid TEXT]...\n  macos-release raw --dmg FILE --out ISO";

pub fn main(args: &[String]) -> i32 {
    match run(args) {
        Ok(lines) => {
            for l in lines {
                println!("{l}");
            }
            0
        }
        Err(e) => {
            eprintln!("macos-release: {e}");
            1
        }
    }
}

fn run(args: &[String]) -> R<Vec<String>> {
    let mode = args.first().map(String::as_str).ok_or(USAGE)?;
    let mut opt: BTreeMap<&str, String> = BTreeMap::new();
    let mut forbid = Vec::new();
    let mut i = 1;
    while i < args.len() {
        let k = args[i].as_str();
        let v = args
            .get(i + 1)
            .ok_or_else(|| format!("{k} needs a value\n{USAGE}"))?
            .clone();
        match k {
            "--forbid" => forbid.push(v),
            "--dist" | "--arch" | "--version" | "--rcodesign" | "--out" | "--icon"
            | "--data-root" | "--epoch" | "--dmg" => {
                if opt.insert(&k[2..], v).is_some() {
                    return Err(format!("{k} given twice"));
                }
            }
            _ => return Err(format!("unknown argument {k}\n{USAGE}")),
        }
        i += 2;
    }
    let need = |k: &str| {
        opt.get(k)
            .cloned()
            .ok_or_else(|| format!("missing --{k}\n{USAGE}"))
    };
    match mode {
        "assemble" => {
            let a = Assembly {
                dist: need("dist")?.into(),
                arch: need("arch")?,
                version: need("version")?,
                rcodesign: need("rcodesign")?.into(),
                icon: opt
                    .get("icon")
                    .cloned()
                    .unwrap_or_else(|| "launch/narwhal3d.png".into())
                    .into(),
                data_root: opt
                    .get("data-root")
                    .cloned()
                    .unwrap_or_else(|| ".".into())
                    .into(),
                out: need("out")?.into(),
                epoch: opt
                    .get("epoch")
                    .map(|e| e.parse().map_err(|_| "bad --epoch"))
                    .transpose()?
                    .unwrap_or(1_767_225_600),
                forbid,
            };
            let (path, mut report) = assemble(&a)?;
            report.push(format!("wrote {}", path.display()));
            Ok(report)
        }
        "verify" => {
            let dmg = fs::read(need("dmg")?).map_err(|e| e.to_string())?;
            let version = need("version")?;
            crate::release_common::validate_preview_version(&version)?;
            let mut r = verify_dmg(&dmg, &need("arch")?, &version, &default_forbid(&forbid))?;
            r.push(
                "macOS release verification PASSED (experimental: ad-hoc signed, not notarized)"
                    .into(),
            );
            Ok(r)
        }
        "raw" => {
            // decoded ISO 9660 image, for inspection with independent ISO tools
            let raw = macos_dmg::read_udif(&fs::read(need("dmg")?).map_err(|e| e.to_string())?)?;
            let out = need("out")?;
            fs::write(&out, raw).map_err(|e| e.to_string())?;
            Ok(vec![format!("wrote {out}")])
        }
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macho::tests::{synth, synth_special};

    /// A fake signed bundle in tree form, sealed the way rcodesign seals it, so the
    /// verifier can be driven without a real cross-built dist.
    /// A synthetic main executable that also carries the release host's literals.
    fn release_host(mut host: Vec<u8>) -> Vec<u8> {
        host.extend_from_slice(crate::release_common::HOST_BUILD_FEATURES_MARKER);
        host.extend_from_slice(crate::release_common::HOSTDOC_GEOMETRY_CORE_MARKER);
        host
    }

    fn bundle(version: &str) -> Tree {
        let c = format!("{APP}/Contents");
        let mut t = Tree::new();
        for d in [
            "",
            "/Contents",
            "/Contents/MacOS",
            "/Contents/MacOS/occt",
            "/Contents/Resources",
            "/Contents/Resources/narwhal3d",
            "/Contents/Resources/narwhal3d/icons",
            "/Contents/Resources/pdf-licenses",
            "/Contents/Resources/packaging",
            "/Contents/_CodeSignature",
        ] {
            t.insert(format!("{APP}{d}"), Entry::Dir { mode: 0o755 });
        }
        let info = info_plist(version, "11.3").unwrap().into_bytes();
        let png = {
            let mut p = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
            p.extend(256u32.to_be_bytes());
            p.extend(256u32.to_be_bytes());
            p
        };
        let files: Vec<(&str, Vec<u8>)> = vec![
            ("Info.plist", info.clone()),
            ("PkgInfo", b"APPL????".to_vec()),
            ("Resources/narwhal3d.icns", icns(&png).unwrap()),
            ("Resources/narwhal3d/icons/box.png", png.clone()),
            ("Resources/pdf-licenses/poppler-COPYING", b"GPL".to_vec()),
            ("Resources/pdf-licenses/SOURCES.lock", b"lock".to_vec()),
            (
                "Resources/packaging/release-manifest.json",
                release_manifest(version, "source x\n")
                    .unwrap()
                    .into_bytes(),
            ),
            (
                "Resources/BUILD-INFO",
                b"source x\ntarget aarch64-apple-darwin deployment 11.3\n".to_vec(),
            ),
            (
                "MacOS/libnarwhal_geometry_core.dylib",
                synth(
                    macho::CPU_ARM64,
                    "@rpath/libnarwhal_geometry_core.dylib",
                    &["@rpath/libTKernel.dylib", "/usr/lib/libc++.1.dylib"],
                    &["@loader_path/occt"],
                    Some("libnarwhal_geometry_core"),
                ),
            ),
            (
                "MacOS/occt/libTKernel.dylib",
                synth(
                    macho::CPU_ARM64,
                    "@rpath/libTKernel.dylib",
                    &["/usr/lib/libSystem.B.dylib"],
                    &[],
                    Some("libTKernel"),
                ),
            ),
        ];
        let mut files = files;
        for h in HELPERS {
            files.push((
                Box::leak(format!("MacOS/{h}").into_boxed_str()),
                synth(
                    macho::CPU_ARM64,
                    "",
                    &["/usr/lib/libSystem.B.dylib"],
                    &[],
                    Some(h),
                ),
            ));
        }
        let mut files2 = String::new();
        for (rel, d) in &files {
            let mode = if macho::is_macho(d) { 0o755 } else { 0o644 };
            t.insert(
                format!("{c}/{rel}"),
                Entry::File {
                    mode,
                    data: d.clone(),
                },
            );
            if *rel == "Info.plist" {
                continue;
            }
            let (k, v) = if macho::is_macho(d) {
                (
                    "cdhash",
                    b64(&macho::parse(d).unwrap()[0]
                        .signature
                        .as_ref()
                        .unwrap()
                        .cdhash),
                )
            } else {
                ("hash2", b64(&sha256(d)))
            };
            files2.push_str(&format!(
                "<key>{rel}</key><dict><key>{k}</key><data>\n\t{v}\n</data></dict>"
            ));
        }
        let cr = format!("<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>files</key><dict/><key>files2</key><dict>{files2}</dict></dict></plist>").into_bytes();
        // main executable: identifier = bundle id, special slots 1 and 3 bound
        let host = synth_special(
            macho::CPU_ARM64,
            "",
            &["@rpath/libnarwhal_geometry_core.dylib"],
            &["@executable_path"],
            Some(BUNDLE_ID),
            &[sha256(&info), vec![0; 32], sha256(&cr)],
        );
        let host = release_host(host);
        t.insert(
            format!("{c}/MacOS/{EXECUTABLE}"),
            Entry::File {
                mode: 0o755,
                data: host,
            },
        );
        t.insert(
            format!("{c}/_CodeSignature/CodeResources"),
            Entry::File {
                mode: 0o644,
                data: cr,
            },
        );
        t
    }

    const V: &str = "0.4.99";

    #[test]
    fn plist_round_trip_and_fields() {
        let p = plist_parse(&info_plist("0.5.0-rc1", "11.3").unwrap()).unwrap();
        assert_eq!(
            p.get("CFBundleShortVersionString").and_then(Plist::str),
            Some("0.5.0")
        );
        assert_eq!(
            p.get("CFBundleIdentifier").and_then(Plist::str),
            Some(BUNDLE_ID)
        );
        assert_eq!(p.get("NSHighResolutionCapable"), Some(&Plist::Bool(true)));
        assert!(plist_parse("<plist><dict><key>a</key></dict></plist>").is_err());
        let w =
            plist_parse("<plist><dict><key>weight</key><real>20</real></dict></plist>").unwrap();
        assert_eq!(w.get("weight"), Some(&Plist::Real(20.0)));
        assert!(bundle_version("0.5").is_err());
        assert_eq!(volume_id("0.5.0"), "NARWHAL_3D_0_5_0");
        assert_eq!(
            dmg_name("0.5.0", "arm64"),
            "Narwhal_3D-0.5.0-macOS-arm64.dmg"
        );
    }

    #[test]
    fn sound_bundle_verifies_in_tree_and_dmg_form() {
        let t = bundle(V);
        let r = verify_app(&t, "arm64", V, &default_forbid(&[])).unwrap();
        assert!(r[0].starts_with("11 Mach-O (arm64)"), "{r:?}");
        let mut v = t.clone();
        v.insert(
            "Applications".into(),
            Entry::Symlink {
                target: "/Applications".into(),
            },
        );
        let dmg =
            macos_dmg::udif(&macos_dmg::iso_image(&v, &volume_id(V), 0).unwrap(), "x").unwrap();
        verify_dmg(&dmg, "arm64", V, &[]).unwrap();
        // without the Applications link, the DMG is refused
        v.remove("Applications");
        let dmg =
            macos_dmg::udif(&macos_dmg::iso_image(&v, &volume_id(V), 0).unwrap(), "x").unwrap();
        assert!(verify_dmg(&dmg, "arm64", V, &[])
            .unwrap_err()
            .contains("Applications"));
    }

    fn red(t: &Tree, want: &str) {
        let e = verify_app(t, "arm64", V, &default_forbid(&["SECRET-HOST".into()])).unwrap_err();
        assert!(e.contains(want), "expected {want:?} in {e:?}");
    }
    fn edit(t: &mut Tree, rel: &str, f: impl FnOnce(&mut Vec<u8>)) {
        match t.get_mut(&format!("{APP}/Contents/{rel}")) {
            Some(Entry::File { data, .. }) => f(data),
            _ => panic!("{rel}"),
        }
    }

    #[test]
    fn every_defect_is_red() {
        let ok = bundle(V);
        assert!(verify_app(&ok, "x86_64", V, &[])
            .unwrap_err()
            .contains("BUILD-INFO target"));
        assert!(verify_app(&ok, "arm64", "0.4.98", &[])
            .unwrap_err()
            .contains("CFBundleShortVersionString"));
        let mut t = ok.clone();
        edit(&mut t, "Resources/BUILD-INFO", |d| {
            d.extend(b"/home/x/.cache/nw-y\n")
        });
        red(&t, "host path marker");
        let mut t = ok.clone();
        edit(&mut t, "Resources/narwhal3d.icns", |d| d.push(0));
        red(&t, "icns");
        let mut t = ok.clone();
        edit(&mut t, "PkgInfo", |d| d[0] = b'X');
        red(&t, "PkgInfo");
        // a modified dylib breaks its own page hashes
        let mut t = ok.clone();
        edit(&mut t, "MacOS/occt/libTKernel.dylib", |d| d[3000] ^= 1);
        red(&t, "code page");
        // a missing dependency does not resolve
        let mut t = ok.clone();
        t.remove(&format!("{APP}/Contents/MacOS/occt/libTKernel.dylib"));
        red(&t, "does not resolve inside the bundle");
        // a changed Info.plist is no longer bound by the main executable
        let mut t = ok.clone();
        edit(&mut t, "Info.plist", |d| {
            let s = String::from_utf8(d.clone())
                .unwrap()
                .replace("graphics-design", "games");
            *d = s.into_bytes();
        });
        red(&t, "does not bind this Info.plist");
        // a resource changed after sealing
        let mut t = ok.clone();
        edit(&mut t, "Resources/BUILD-INFO", |d| d.push(b'\n'));
        red(&t, "not sealed by CodeResources");
        // wrong mode
        let mut t = ok.clone();
        if let Some(Entry::File { mode, .. }) =
            t.get_mut(&format!("{APP}/Contents/MacOS/{EXECUTABLE}"))
        {
            *mode = 0o644;
        }
        red(&t, "mode 644");
        // absolute build rpath
        let mut t = ok.clone();
        let bad = synth(
            macho::CPU_ARM64,
            "@rpath/libTKernel.dylib",
            &[],
            &["/work/out/lib"],
            Some("libTKernel"),
        );
        edit(&mut t, "MacOS/occt/libTKernel.dylib", |d| *d = bad);
        red(&t, "rpath /work/out/lib is not bundle-relative");
        // a dependency on a host library outside the system
        let mut t = ok.clone();
        let bad = synth(
            macho::CPU_ARM64,
            "@rpath/libTKernel.dylib",
            &["/opt/homebrew/lib/libfoo.dylib"],
            &[],
            Some("libTKernel"),
        );
        edit(&mut t, "MacOS/occt/libTKernel.dylib", |d| *d = bad);
        red(&t, "/opt/homebrew/lib/libfoo.dylib does not resolve");
        // unsigned
        let mut t = ok.clone();
        let bad = synth(macho::CPU_ARM64, "@rpath/libTKernel.dylib", &[], &[], None);
        edit(&mut t, "MacOS/occt/libTKernel.dylib", |d| *d = bad);
        red(&t, "no code signature");
        // the wrong architecture
        let mut t = ok.clone();
        let bad = synth(
            macho::CPU_X86_64,
            "@rpath/libTKernel.dylib",
            &[],
            &[],
            Some("libTKernel"),
        );
        edit(&mut t, "MacOS/occt/libTKernel.dylib", |d| *d = bad);
        red(&t, "expected arm64 only");
        // a symlink inside the bundle
        let mut t = ok.clone();
        t.insert(
            format!("{APP}/Contents/MacOS/link"),
            Entry::Symlink {
                target: "/usr/lib".into(),
            },
        );
        red(&t, "symlink");
        // a different, validly signed dylib: its cdhash is not the sealed one
        let mut t = ok.clone();
        let other = synth(
            macho::CPU_ARM64,
            "@rpath/libTKernel.dylib",
            &["/usr/lib/libSystem.B.dylib"],
            &[],
            Some("libTKernel-other"),
        );
        edit(&mut t, "MacOS/occt/libTKernel.dylib", |d| *d = other);
        red(&t, "cdhash not sealed");
        // an icns whose only image is not a PNG
        let mut t = ok.clone();
        edit(&mut t, "Resources/narwhal3d.icns", |d| d[16] = b'J');
        red(&t, "icns has no PNG");
        // MEASURED 0.5.0 layout: no icon folder at all (and its seal entry gone)
        let mut t = ok.clone();
        t.retain(|k, _| !k.contains("Resources/narwhal3d/"));
        red(&t, "Resources/narwhal3d/icons is missing");
        // an icon folder with no PNG
        let mut t = ok.clone();
        t.remove(&format!("{APP}/Contents/Resources/narwhal3d/icons/box.png"));
        red(&t, "holds no PNG");
        // a corrupt icon
        let mut t = ok.clone();
        edit(&mut t, "Resources/narwhal3d/icons/box.png", |d| d[1] = b'X');
        red(&t, "not a PNG");
        // MEASURED 0.5.0 layout: a helper program missing beside the host
        for h in HELPERS {
            let mut t = ok.clone();
            t.remove(&format!("{APP}/Contents/MacOS/{h}"));
            red(&t, &format!("missing helper program Contents/MacOS/{h}"));
        }
        // MEASURED 0.5.0 layout: no release manifest, so the welcome said "Not provided"
        let mut t = ok.clone();
        t.remove(&format!("{APP}/Contents/Resources/{MANIFEST}"));
        red(
            &t,
            "missing Contents/Resources/packaging/release-manifest.json",
        );
        let mut t = ok.clone();
        edit(&mut t, &format!("Resources/{MANIFEST}"), |d| {
            *d = release_manifest("0.4.1", "source x\n")
                .unwrap()
                .into_bytes()
        });
        red(&t, "does not name");
        // the PDF renderer without its license texts
        for l in PDF_LICENSES {
            let mut t = ok.clone();
            t.remove(&format!("{APP}/Contents/Resources/{l}"));
            red(&t, &format!("missing Contents/Resources/{l}"));
        }
        // stale CodeResources entry
        let mut t = ok;
        t.remove(&format!("{APP}/Contents/PkgInfo"));
        red(&t, "PkgInfo");
    }
}
