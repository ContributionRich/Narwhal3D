//! Reproducible source for the Linux PDF renderer bundle.
//!
//! `pdf-renderer fetch --output DIR` downloads (or reuses the verified cache of)
//! every binary and source RPM pinned in `packaging/linux-pdf.lock.json`,
//! checks each RPM's SHA-256 against the lock, unpacks the xz-compressed cpio
//! payloads in Rust (no rpm2cpio/cpio/xz on the host) and stages exactly the
//! locked files. Every staged file must match its locked size and SHA-256, and
//! the result is then admitted by [`crate::pdf_bundle`] (inventory, ELF
//! closure, GLIBC ceiling) exactly as the release assembler admits it. The two
//! project-authored files (`pdf-data/fonts.conf`, `pdf-licenses/README.txt`)
//! come from the source tree. Nothing is rebuilt: these are the unmodified
//! distribution binaries the lock names.
use crate::fetch_locked::{default_cache_dir, fetch_artifact, Artifact};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

pub type R<T> = Result<T, String>;

/// Project-authored members and their source-tree origins.
pub const PROJECT_FILES: [(&str, &str); 2] = [
    ("pdf-data/fonts.conf", "packaging/pdf-fonts.conf"),
    ("pdf-licenses/README.txt", "licenses/PDF-Poppler-NOTICE.txt"),
];

/// Members that no binary RPM installs, taken from a pinned source RPM's
/// upstream tarball: (bundle name, source RPM, tarball, tar member).
pub const SOURCE_MEMBERS: [(&str, &str, &str, &str); 1] = [(
    "pdf-licenses/dejavu-fonts/LICENSE",
    "dejavu-fonts-2.35-7.el8.src.rpm",
    "dejavu-fonts-2.35.tar.bz2",
    "dejavu-fonts-2.35/LICENSE",
)];

fn source_member(srpm: &[u8], tarball: &str, member: &str) -> R<Vec<u8>> {
    use std::io::Read;
    let members = cpio_members(&rpm_payload(srpm)?)?;
    let Some(Member::File(compressed)) = members.get(&format!("/{tarball}")) else {
        return Err(format!("source RPM lacks {tarball}"));
    };
    let mut tar = Vec::new();
    bzip2::read::BzDecoder::new(&compressed[..])
        .read_to_end(&mut tar)
        .map_err(|e| format!("{tarball}: {e}"))?;
    let wanted: BTreeSet<String> = [member.to_string()].into();
    crate::runtime_libs::tar_members(&tar, &wanted)?
        .remove(member)
        .ok_or_else(|| format!("{tarball} lacks {member}"))
}

const TAG_PAYLOADFORMAT: u32 = 1124;
const TAG_PAYLOADCOMPRESSOR: u32 = 1125;
const MAX_SYMLINK_HOPS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Member {
    File(Vec<u8>),
    Symlink(String),
}

fn be32(b: &[u8], at: usize) -> R<u32> {
    b.get(at..at + 4)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| "truncated RPM header".to_string())
}

/// Parses one RPM header structure at `at`; returns (string tags, end offset).
fn header(b: &[u8], at: usize) -> R<(BTreeMap<u32, String>, usize)> {
    if b.get(at..at + 4) != Some(&[0x8e, 0xad, 0xe8, 0x01][..]) {
        return Err("bad RPM header magic".into());
    }
    let count = be32(b, at + 8)? as usize;
    let size = be32(b, at + 12)? as usize;
    if count > 100_000 || size > 64 << 20 {
        return Err("implausible RPM header size".into());
    }
    let store = at + 16 + count * 16;
    let end = store + size;
    if end > b.len() {
        return Err("truncated RPM header store".into());
    }
    let mut tags = BTreeMap::new();
    for i in 0..count {
        let e = at + 16 + i * 16;
        let (tag, kind, offset) = (be32(b, e)?, be32(b, e + 4)?, be32(b, e + 8)? as usize);
        if kind == 6 && offset < size {
            let s = &b[store + offset..end];
            let n = s.iter().position(|&c| c == 0).unwrap_or(s.len());
            tags.insert(tag, String::from_utf8_lossy(&s[..n]).into_owned());
        }
    }
    Ok((tags, end))
}

/// Returns the decompressed cpio payload of an RPM.
pub fn rpm_payload(b: &[u8]) -> R<Vec<u8>> {
    if b.get(..4) != Some(&[0xed, 0xab, 0xee, 0xdb][..]) {
        return Err("not an RPM (bad lead magic)".into());
    }
    let (_, sig_end) = header(b, 96)?;
    let (tags, end) = header(b, sig_end.div_ceil(8) * 8)?;
    if tags.get(&TAG_PAYLOADFORMAT).map(String::as_str) != Some("cpio") {
        return Err("RPM payload is not cpio".into());
    }
    let mut raw = &b[end..];
    let mut out = Vec::new();
    match tags.get(&TAG_PAYLOADCOMPRESSOR).map(String::as_str) {
        Some("xz") => xz_decompress(&mut raw, &mut out)?,
        Some("gzip") => {
            use std::io::Read;
            flate2::read::GzDecoder::new(raw)
                .read_to_end(&mut out)
                .map_err(|e| format!("RPM gzip payload: {e}"))?;
        }
        other => return Err(format!("unsupported RPM payload compressor: {other:?}")),
    }
    Ok(out)
}

fn varint(b: &mut &[u8]) -> R<u64> {
    let mut v = 0u64;
    for i in 0..9 {
        let (&c, rest) = b.split_first().ok_or("truncated xz varint")?;
        *b = rest;
        v |= u64::from(c & 0x7f) << (7 * i);
        if c & 0x80 == 0 {
            return Ok(v);
        }
    }
    Err("xz varint too long".into())
}

/// Minimal single-stream xz container reader over LZMA2 blocks. Integrity is
/// carried by the locked SHA-256 of the whole RPM; a SHA-256 block check (the
/// EL8 default, unsupported by lzma-rs's own container reader) is verified too.
pub fn xz_decompress(input: &mut &[u8], out: &mut Vec<u8>) -> R<()> {
    let b = *input;
    if b.get(..6) != Some(&[0xfd, b'7', b'z', b'X', b'Z', 0][..]) || b.len() < 12 {
        return Err("bad xz stream header".into());
    }
    let check = b[7] & 0x0f;
    let check_len = match check {
        0 => 0,
        1 => 4,
        4 => 8,
        10 => 32,
        c => return Err(format!("unsupported xz check type {c}")),
    };
    let mut at = 12;
    loop {
        let size_byte = *b.get(at).ok_or("truncated xz block")?;
        if size_byte == 0 {
            return Ok(()); // index follows; the RPM hash pins the remainder
        }
        let header_len = (usize::from(size_byte) + 1) * 4;
        let mut h = b
            .get(at + 1..at + header_len)
            .ok_or("truncated xz block header")?;
        let flags = h[0];
        h = &h[1..];
        if flags & 0x03 != 0 || flags & 0x3c != 0 {
            return Err("xz block must use exactly the LZMA2 filter".into());
        }
        if flags & 0x40 != 0 {
            varint(&mut h)?;
        }
        if flags & 0x80 != 0 {
            varint(&mut h)?;
        }
        if varint(&mut h)? != 0x21 {
            return Err("xz block filter is not LZMA2".into());
        }
        let mut data = &b[at + header_len..];
        let before = (data.len(), out.len());
        lzma_rs::lzma2_decompress(&mut data, out).map_err(|e| format!("xz LZMA2: {e:?}"))?;
        at += header_len + (before.0 - data.len());
        at = at.div_ceil(4) * 4;
        let sum = b.get(at..at + check_len).ok_or("truncated xz check")?;
        if check == 10 && Sha256::digest(&out[before.1..])[..] != *sum {
            return Err("xz block SHA-256 check mismatch".into());
        }
        at += check_len;
    }
}

fn hex(b: &[u8], at: usize) -> R<usize> {
    let s = b.get(at..at + 8).ok_or("truncated cpio header")?;
    usize::from_str_radix(std::str::from_utf8(s).map_err(|e| e.to_string())?, 16)
        .map_err(|e| format!("bad cpio field: {e}"))
}

/// Parses a newc ("070701") cpio archive into absolute-path members.
pub fn cpio_members(b: &[u8]) -> R<BTreeMap<String, Member>> {
    let mut out = BTreeMap::new();
    let mut at = 0;
    loop {
        if b.get(at..at + 6) != Some(&b"070701"[..]) {
            return Err(format!("bad cpio magic at {at}"));
        }
        let mode = hex(b, at + 14)?;
        let size = hex(b, at + 54)?;
        let namesize = hex(b, at + 94)?;
        let name_at = at + 110;
        let name = b
            .get(name_at..name_at + namesize.saturating_sub(1))
            .ok_or("truncated cpio name")?;
        let name = std::str::from_utf8(name).map_err(|e| e.to_string())?;
        let data_at = (name_at + namesize).div_ceil(4) * 4;
        let data = b
            .get(data_at..data_at + size)
            .ok_or("truncated cpio data")?;
        if name == "TRAILER!!!" {
            return Ok(out);
        }
        let path = format!("/{}", name.trim_start_matches("./").trim_start_matches('/'));
        match mode & 0o170000 {
            0o100000 => {
                out.insert(path, Member::File(data.to_vec()));
            }
            0o120000 => {
                let target = String::from_utf8(data.to_vec()).map_err(|e| e.to_string())?;
                out.insert(path, Member::Symlink(target));
            }
            _ => (),
        }
        at = (data_at + size).div_ceil(4) * 4;
    }
}

fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for p in path.split('/') {
        match p {
            "" | "." => (),
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Follows symlinks within the extracted package set.
pub fn resolve<'a>(index: &'a BTreeMap<String, Member>, path: &str) -> Option<&'a [u8]> {
    let mut path = path.to_string();
    for _ in 0..MAX_SYMLINK_HOPS {
        match index.get(&path)? {
            Member::File(bytes) => return Some(bytes),
            Member::Symlink(target) => {
                let base = path.rsplit_once('/').map_or("", |(d, _)| d);
                path = normalize(&if target.starts_with('/') {
                    target.clone()
                } else {
                    format!("{base}/{target}")
                });
            }
        }
    }
    None
}

/// Installed-path candidates for one locked bundle member.
pub fn candidates(name: &str) -> Vec<String> {
    let (head, rest) = name.split_once('/').unwrap_or((name, ""));
    match head {
        "pdfinfo" | "pdftoppm" if rest.is_empty() => vec![format!("/usr/bin/{name}")],
        "pdf-libs" => vec![format!("/usr/lib64/{rest}"), format!("/lib64/{rest}")],
        "pdf-data" => match rest.split_once('/') {
            Some(("poppler", r)) => vec![format!("/usr/share/poppler/{r}")],
            Some(("fonts", r)) => vec![
                format!("/usr/share/fonts/dejavu/{r}"),
                format!("/usr/share/fonts/dejavu-sans-fonts/{r}"),
            ],
            _ => vec![],
        },
        "pdf-licenses" => vec![
            format!("/usr/share/licenses/{rest}"),
            format!("/usr/share/doc/{rest}"),
        ],
        _ => vec![],
    }
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn pinned(id: &str, url: &Value, file: &Value, digest: &Value) -> R<Artifact> {
    let (url, filename, digest) = (
        url.as_str().ok_or("PDF lock URL missing")?,
        file.as_str().ok_or("PDF lock filename missing")?,
        digest.as_str().ok_or("PDF lock digest missing")?,
    );
    if filename.contains('/') || !url.ends_with(&format!("/{filename}")) {
        return Err(format!("PDF lock URL does not name its file: {id}"));
    }
    Ok(Artifact {
        id: id.into(),
        kind: "rpm".into(),
        version: String::new(),
        filename: filename.into(),
        url: url.into(),
        sha256: digest.into(),
        executable: false,
        allowed_redirect_hosts: vec![],
        archive_root: None,
    })
}

/// Selects the bytes for one lock member; must match the pinned size and SHA-256.
pub fn select(
    name: &str,
    pin: &Value,
    index: &BTreeMap<String, Member>,
    sources: &BTreeMap<String, Vec<u8>>,
    root: &Path,
) -> R<Vec<u8>> {
    let want = pin["sha256"].as_str().ok_or("pin sha256 missing")?;
    let found: Vec<Vec<u8>> = if let Some(srpm) = name.strip_prefix("pdf-source/") {
        sources.get(srpm).cloned().into_iter().collect()
    } else if let Some((_, srpm, tarball, member)) =
        SOURCE_MEMBERS.iter().find(|(n, ..)| *n == name)
    {
        let srpm = sources
            .get(*srpm)
            .ok_or_else(|| format!("{srpm} not pinned"))?;
        vec![source_member(srpm, tarball, member)?]
    } else if let Some((_, rel)) = PROJECT_FILES.iter().find(|(n, _)| *n == name) {
        vec![fs::read(root.join(rel)).map_err(|e| format!("{rel}: {e}"))?]
    } else {
        candidates(name)
            .iter()
            .filter_map(|p| resolve(index, p).map(<[u8]>::to_vec))
            .collect()
    };
    if found.is_empty() {
        return Err(format!("no locked package provides {name}"));
    }
    found
        .into_iter()
        .find(|b| sha(b) == want && Some(b.len() as u64) == pin["bytes"].as_u64())
        .ok_or_else(|| format!("{name}: packaged bytes differ from the lock pin"))
}

/// Downloads/extracts/admits the locked PDF renderer into a new directory `output`.
pub fn fetch(root: &Path, cache: &Path, output: &Path, offline: bool) -> R<Value> {
    let (lock, lock_sha) = crate::pdf_bundle::lock(root, None)?;
    if fs::symlink_metadata(output).is_ok() {
        return Err(format!("output already exists: {}", output.display()));
    }
    let packages = lock["packages"].as_object().ok_or("PDF packages missing")?;
    let mut index = BTreeMap::new();
    let mut sources = BTreeMap::new();
    for (name, p) in packages {
        let bin = pinned(
            name,
            &p["binary_url"],
            &p["binary_rpm"],
            &p["binary_rpm_sha256"],
        )?;
        let bytes = fs::read(fetch_artifact(&bin, cache, offline)?).map_err(|e| e.to_string())?;
        for (path, member) in cpio_members(&rpm_payload(&bytes)?)? {
            if index.get(&path).is_some_and(|m| m != &member) {
                return Err(format!("conflicting packaged path {path}"));
            }
            index.insert(path, member);
        }
        let src = pinned(
            name,
            &p["source_url"],
            &p["source_rpm"],
            &p["source_rpm_sha256"],
        )?;
        let bytes = fs::read(fetch_artifact(&src, cache, offline)?).map_err(|e| e.to_string())?;
        sources.insert(src.filename, bytes);
    }
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let partial = parent.join(format!(
        ".{}.partial",
        output
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("bad output name")?
    ));
    if partial.exists() {
        fs::remove_dir_all(&partial).map_err(|e| e.to_string())?;
    }
    fs::create_dir_all(&partial).map_err(|e| e.to_string())?;
    fs::set_permissions(&partial, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    let files = lock["files"].as_object().ok_or("PDF lock files missing")?;
    let staged = (|| -> R<()> {
        for (name, pin) in files {
            let bytes = select(name, pin, &index, &sources, root)?;
            let path = partial.join(name);
            let dir = path.parent().ok_or("missing parent")?;
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            fs::write(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
            let native = pin["executable"] == true || name.starts_with("pdf-libs/");
            fs::set_permissions(
                &path,
                fs::Permissions::from_mode(if native { 0o755 } else { 0o644 }),
            )
            .map_err(|e| e.to_string())?;
        }
        set_dir_modes(&partial)
    })();
    if let Err(e) = staged {
        let _ = fs::remove_dir_all(&partial);
        return Err(e);
    }
    let admission = crate::pdf_bundle::dispatch(&json!({
        "action": "verify",
        "root": root.to_string_lossy(),
        "directory": partial.to_string_lossy(),
    }));
    let admission = match admission {
        Ok(v) => v,
        Err(e) => {
            let _ = fs::remove_dir_all(&partial);
            return Err(format!("fetched PDF bundle refused by admission: {e}"));
        }
    };
    fs::rename(&partial, output).map_err(|e| e.to_string())?;
    let source_rpms: BTreeSet<_> = sources.keys().cloned().collect();
    Ok(json!({
        "directory": output.to_string_lossy(),
        "lock_sha256": lock_sha,
        "files": files.len(),
        "source_rpms": source_rpms.len(),
        "admission": admission,
    }))
}

fn set_dir_modes(dir: &Path) -> R<()> {
    for e in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let p = e.map_err(|e| e.to_string())?.path();
        if p.is_dir() {
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755))
                .map_err(|e| e.to_string())?;
            set_dir_modes(&p)?;
        }
    }
    Ok(())
}

pub const USAGE: &str = "usage: narwhal-source-tools pdf-renderer fetch --output DIR [--cache DIR] [--offline] [--root DIR]";

fn cli(args: &[String]) -> R<()> {
    let mut root = crate::pure_gate::project_root();
    let (mut output, mut cache, mut offline): (Option<PathBuf>, Option<PathBuf>, bool) =
        (None, None, false);
    if args.first().map(String::as_str) != Some("fetch") {
        return Err(USAGE.into());
    }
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
            _ => return Err(USAGE.into()),
        }
        i += 1;
    }
    let cache = cache.map_or_else(|| default_cache_dir().map(|c| c.join("pdf-renderer")), Ok)?;
    let report = fetch(&root, &cache, &output.ok_or(USAGE)?, offline)?;
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
    Ok(())
}

pub fn main(args: &[String]) -> i32 {
    match cli(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("pdf-renderer: error: {e}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn newc(name: &str, mode: u32, data: &[u8]) -> Vec<u8> {
        let n = name.len() + 1;
        let mut h =
            format!(
            "070701{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}",
            0, mode, 0, 0, 1, 0, data.len(), 0, 0, 0, 0, n, 0
        )
            .into_bytes();
        h.extend_from_slice(name.as_bytes());
        h.push(0);
        h.resize(h.len().div_ceil(4) * 4, 0);
        h.extend_from_slice(data);
        h.resize(h.len().div_ceil(4) * 4, 0);
        h
    }

    fn archive(entries: &[(&str, u32, &[u8])]) -> Vec<u8> {
        let mut a = Vec::new();
        for (n, m, d) in entries {
            a.extend(newc(n, *m, d));
        }
        a.extend(newc("TRAILER!!!", 0, b""));
        a
    }

    fn rpm_header(tags: &[(u32, &str)]) -> Vec<u8> {
        let mut store = Vec::new();
        let mut index = Vec::new();
        for (tag, s) in tags {
            for v in [*tag, 6, store.len() as u32, 1] {
                index.extend(v.to_be_bytes());
            }
            store.extend(s.as_bytes());
            store.push(0);
        }
        let mut h = vec![0x8e, 0xad, 0xe8, 0x01, 0, 0, 0, 0];
        h.extend((tags.len() as u32).to_be_bytes());
        h.extend((store.len() as u32).to_be_bytes());
        h.extend(index);
        h.extend(store);
        h
    }

    fn rpm(compressor: &str, payload: &[u8]) -> Vec<u8> {
        let mut b = vec![0xed, 0xab, 0xee, 0xdb];
        b.resize(96, 0);
        b.extend(rpm_header(&[(1000, "sig")]));
        b.resize(b.len().div_ceil(8) * 8, 0);
        b.extend(rpm_header(&[
            (TAG_PAYLOADFORMAT, "cpio"),
            (TAG_PAYLOADCOMPRESSOR, compressor),
        ]));
        if compressor == "gzip" {
            use std::io::Write;
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            gz.write_all(payload).unwrap();
            b.extend(gz.finish().unwrap());
        } else {
            b.extend(xz_sha256(payload));
        }
        b
    }

    /// One-block xz stream with the SHA-256 check type EL8 RPMs use.
    fn xz_sha256(payload: &[u8]) -> Vec<u8> {
        let mut x = vec![0xfd, b'7', b'z', b'X', b'Z', 0, 0, 10, 0, 0, 0, 0];
        x.extend([2, 0, 0x21, 1, 16, 0, 0, 0, 0, 0, 0, 0]); // header: LZMA2, dict prop
        lzma_rs::lzma2_compress(&mut &payload[..], &mut x).unwrap();
        x.resize(x.len().div_ceil(4) * 4, 0);
        x.extend(Sha256::digest(payload));
        x.push(0); // index indicator
        x
    }

    #[test]
    fn xz_sha256_block_check_is_verified() {
        let good = xz_sha256(b"poppler payload");
        let mut out = Vec::new();
        xz_decompress(&mut &good[..], &mut out).unwrap();
        assert_eq!(out, b"poppler payload");
        let mut bad = good.clone();
        let at = bad.len() - 2;
        bad[at] ^= 1;
        assert!(xz_decompress(&mut &bad[..], &mut Vec::new())
            .unwrap_err()
            .contains("SHA-256"));
    }

    fn srpm_with(tarball: &str, member: &str, body: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut tar = vec![0u8; 512];
        tar[..member.len()].copy_from_slice(member.as_bytes());
        tar[124..136].copy_from_slice(format!("{:011o}\0", body.len()).as_bytes());
        tar[156] = b'0';
        tar.extend(body);
        tar.resize(tar.len().div_ceil(512) * 512 + 1024, 0);
        let mut bz = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
        bz.write_all(&tar).unwrap();
        rpm(
            "gzip",
            &archive(&[(tarball, 0o100644, &bz.finish().unwrap())]),
        )
    }

    #[test]
    fn source_member_comes_from_the_srpm_tarball() {
        let srpm = srpm_with("pkg-1.tar.bz2", "pkg-1/LICENSE", b"lic!");
        assert_eq!(
            source_member(&srpm, "pkg-1.tar.bz2", "pkg-1/LICENSE").unwrap(),
            b"lic!"
        );
        assert!(source_member(&srpm, "pkg-1.tar.bz2", "pkg-1/OTHER").is_err());
        // select() routes the DejaVu license to its pinned source RPM tarball.
        let (name, srpm_name, tarball, member) = SOURCE_MEMBERS[0];
        let sources: BTreeMap<_, _> =
            [(srpm_name.to_string(), srpm_with(tarball, member, b"vera"))].into();
        let pin = json!({"sha256": sha(b"vera"), "bytes": 4});
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert_eq!(
            select(name, &pin, &BTreeMap::new(), &sources, &root).unwrap(),
            b"vera"
        );
    }

    #[test]
    fn rpm_xz_cpio_round_trip_resolves_relative_symlinks() {
        let cpio = archive(&[
            ("./usr/lib64/libpoppler.so.104.0.0", 0o100755, b"ELFDATA"),
            (
                "./usr/lib64/libpoppler.so.104",
                0o120777,
                b"libpoppler.so.104.0.0",
            ),
            ("./usr/share/doc/x", 0o040755, b""),
            ("./usr/lib64/up", 0o120777, b"../lib64/libpoppler.so.104"),
        ]);
        let members = cpio_members(&rpm_payload(&rpm("xz", &cpio)).unwrap()).unwrap();
        assert_eq!(members.len(), 3, "directories are not members");
        assert_eq!(
            resolve(&members, "/usr/lib64/libpoppler.so.104"),
            Some(&b"ELFDATA"[..])
        );
        assert_eq!(resolve(&members, "/usr/lib64/up"), Some(&b"ELFDATA"[..]));
        assert_eq!(resolve(&members, "/usr/lib64/missing"), None);
    }

    #[test]
    fn unsupported_compressor_and_symlink_loops_are_refused() {
        assert!(rpm_payload(&rpm("lzip", b"x"))
            .unwrap_err()
            .contains("compressor"));
        let loop_ = archive(&[("a", 0o120777, b"b"), ("b", 0o120777, b"a")]);
        assert_eq!(resolve(&cpio_members(&loop_).unwrap(), "/a"), None);
    }

    #[test]
    fn selection_requires_the_pinned_hash_and_size() {
        let mut index = BTreeMap::new();
        index.insert(
            "/usr/bin/pdfinfo".to_string(),
            Member::File(b"good".to_vec()),
        );
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pin = json!({"sha256": sha(b"good"), "bytes": 4});
        assert_eq!(
            select("pdfinfo", &pin, &index, &BTreeMap::new(), &root).unwrap(),
            b"good"
        );
        let wrong = json!({"sha256": sha(b"evil"), "bytes": 4});
        assert!(select("pdfinfo", &wrong, &index, &BTreeMap::new(), &root).is_err());
        assert!(select("pdftoppm", &pin, &index, &BTreeMap::new(), &root).is_err());
    }

    #[test]
    fn every_committed_pin_has_a_provider_rule() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let (lock, _) = crate::pdf_bundle::lock(&root, None).unwrap();
        for name in lock["files"].as_object().unwrap().keys() {
            let project = PROJECT_FILES.iter().any(|(n, _)| n == name)
                || SOURCE_MEMBERS.iter().any(|(n, ..)| n == name);
            assert!(
                project || name.starts_with("pdf-source/") || !candidates(name).is_empty(),
                "{name}"
            );
        }
        for (name, rel) in PROJECT_FILES {
            let pin = &lock["files"][name];
            let bytes = fs::read(root.join(rel)).unwrap();
            assert_eq!(pin["sha256"], sha(&bytes), "{rel} drifted from the lock");
        }
    }
}
