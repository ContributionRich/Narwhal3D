//! Pure-Rust `.tar.gz` verification and safe extraction for pinned `rhino3dm-8.35.0` sdist.

use crate::staging::{sha256_bytes, sha256_file};
use flate2::read::GzDecoder;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::{Component, Path},
};

const BLOCK_SIZE: usize = 512;
const SDIST_PREFIX: &str = "rhino3dm-8.35.0/";
const VERIFIED_PREFIXES: &[&str] = &["src/bindings/", "src/lib/opennurbs/", "src/lib/pybind11/"];

fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<bool, String> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => {
                if filled == 0 {
                    return Ok(false);
                }
                return Err("truncated tar archive".into());
            }
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("tar read error: {err}")),
        }
    }
    Ok(true)
}

fn cstr_field(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn parse_octal(bytes: &[u8]) -> Result<u64, String> {
    let text = cstr_field(bytes);
    let trimmed = text.trim_matches(|c: char| c == ' ' || c == '\0');
    if trimmed.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(trimmed, 8)
        .map_err(|err| format!("invalid tar octal field {trimmed:?}: {err}"))
}

fn parse_pax_path(data: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(data);
    let mut rest = text.as_ref();
    while !rest.is_empty() {
        let space = rest.find(' ')?;
        let len: usize = rest[..space].parse().ok()?;
        if len == 0 || len > rest.len() {
            break;
        }
        let record = &rest[space + 1..len];
        if let Some(val) = record.strip_prefix("path=") {
            return Some(val.trim_end_matches('\n').to_string());
        }
        rest = &rest[len..];
    }
    None
}

fn sanitize_relative_path(raw: &str) -> Result<String, String> {
    let normalized = raw.replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./");
    let path = Path::new(trimmed);
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(seg) => parts.push(seg.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("unsafe archive member path: {raw}"));
            }
        }
    }
    Ok(parts.join("/"))
}

fn visit_tar_gz<F>(archive: &Path, mut visitor: F) -> Result<(), String>
where
    F: FnMut(&str, u8, &[u8]) -> Result<(), String>,
{
    let file = fs::File::open(archive)
        .map_err(|err| format!("failed to open archive {}: {err}", archive.display()))?;
    let mut decoder = GzDecoder::new(file);
    let mut header = [0u8; BLOCK_SIZE];
    let mut next_long_name: Option<String> = None;
    let mut next_pax_path: Option<String> = None;

    while read_exact_or_eof(&mut decoder, &mut header)? {
        if header.iter().all(|b| *b == 0) {
            break;
        }
        let typeflag = header[156];
        let size = parse_octal(&header[124..136])?;
        let mut data = vec![0u8; size as usize];
        if size > 0 && !read_exact_or_eof(&mut decoder, &mut data)? {
            return Err("truncated tar entry payload".into());
        }
        let rem = (size as usize) % BLOCK_SIZE;
        if rem != 0 {
            let mut pad = [0u8; BLOCK_SIZE];
            let pad_len = BLOCK_SIZE - rem;
            if !read_exact_or_eof(&mut decoder, &mut pad[..pad_len])? {
                return Err("truncated tar entry padding".into());
            }
        }
        match typeflag {
            b'L' => {
                let end = data.iter().position(|b| *b == 0).unwrap_or(data.len());
                next_long_name = Some(String::from_utf8_lossy(&data[..end]).into_owned());
            }
            b'x' => {
                if let Some(p) = parse_pax_path(&data) {
                    next_pax_path = Some(p);
                }
            }
            b'g' => {}
            _ => {
                let raw_name = if let Some(p) = next_pax_path.take() {
                    next_long_name = None;
                    p
                } else if let Some(l) = next_long_name.take() {
                    l
                } else {
                    let name = cstr_field(&header[0..100]);
                    let prefix = cstr_field(&header[345..500]);
                    if prefix.is_empty() {
                        name
                    } else {
                        format!("{prefix}/{name}")
                    }
                };
                visitor(&raw_name, typeflag, &data)?;
            }
        }
    }
    Ok(())
}

/// Verify the `.tar.gz` sdist hash and every extracted file under
/// `src/bindings`, `src/lib/opennurbs`, and `src/lib/pybind11`.
pub fn verify_sdist_and_tree(
    archive: &Path,
    tree: &Path,
    expected_sdist_sha: &str,
    mismatch_prefix: &str,
) -> Result<BTreeMap<String, String>, String> {
    if sha256_file(archive)? != expected_sdist_sha {
        return Err("rhino3dm source archive hash mismatch; refusing build".into());
    }
    let mut inputs = BTreeMap::new();
    visit_tar_gz(archive, |raw_name, typeflag, data| {
        if typeflag != b'0' && typeflag != 0 {
            return Ok(());
        }
        let clean = sanitize_relative_path(raw_name)?;
        let Some(relative) = clean.strip_prefix(SDIST_PREFIX) else {
            return Ok(());
        };
        if !VERIFIED_PREFIXES.iter().any(|p| relative.starts_with(p)) {
            return Ok(());
        }
        let disk_path = tree.join(relative);
        let expected = sha256_bytes(data);
        let matches =
            disk_path.is_file() && sha256_file(&disk_path).is_ok_and(|actual| actual == expected);
        if !matches {
            return Err(format!("{mismatch_prefix}: {relative}"));
        }
        inputs.insert(relative.to_string(), expected);
        Ok(())
    })?;
    if inputs.is_empty() {
        return Err("empty upstream source inventory".into());
    }
    Ok(inputs)
}

/// Safely extract regular files and directories from a `.tar.gz` archive (matching `filter='data'`).
pub fn extract_tar_gz(archive: &Path, destination: &Path) -> Result<(), String> {
    visit_tar_gz(archive, |raw_name, typeflag, data| {
        let clean = sanitize_relative_path(raw_name)?;
        if clean.is_empty() {
            return Ok(());
        }
        let target = destination.join(&clean);
        match typeflag {
            b'5' => {
                fs::create_dir_all(&target)
                    .map_err(|err| format!("failed to create dir {}: {err}", target.display()))?;
            }
            b'0' | 0 => {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(|err| {
                        format!("failed to create parent {}: {err}", parent.display())
                    })?;
                }
                fs::write(&target, data)
                    .map_err(|err| format!("failed to write {}: {err}", target.display()))?;
            }
            _ => {}
        }
        Ok(())
    })
}
