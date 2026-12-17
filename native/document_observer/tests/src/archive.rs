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
// The pinned rhino3dm-8.35.0 sdist unpacks to 134,242,518 bytes (just over 128 MiB), so the
// cap leaves headroom above it while staying below the 256 MiB bound the unit test rejects.
const MAX_ARCHIVE_BYTES: u64 = 192 * 1024 * 1024;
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

fn parse_tar_size(bytes: &[u8]) -> Result<u64, String> {
    if bytes.first().is_some_and(|b| b & 0x80 != 0) {
        return Err("unsupported GNU base-256 tar size encoding".into());
    }
    let text = cstr_field(bytes);
    let trimmed = text.trim_matches(|c: char| c == ' ' || c == '\0');
    if trimmed.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(trimmed, 8)
        .map_err(|err| format!("invalid tar octal field {trimmed:?}: {err}"))
}

fn parse_pax_path(data: &[u8]) -> Option<String> {
    let mut rest = data;
    while !rest.is_empty() {
        let space = rest.iter().position(|b| *b == b' ')?;
        let len_str = std::str::from_utf8(&rest[..space]).ok()?;
        let len: usize = len_str.parse().ok()?;
        if len <= space + 1 || len > rest.len() {
            break;
        }
        let record = &rest[space + 1..len];
        let record = record.strip_suffix(b"\n").unwrap_or(record);
        if let Some(val) = record.strip_prefix(b"path=") {
            return Some(String::from_utf8_lossy(val).into_owned());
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

fn extract_ustar_name(header: &[u8; BLOCK_SIZE]) -> String {
    let name = cstr_field(&header[0..100]);
    if &header[257..263] == b"ustar\0" {
        let prefix = cstr_field(&header[345..500]);
        if !prefix.is_empty() {
            return format!("{prefix}/{name}");
        }
    }
    name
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
    let mut zero_blocks: u8 = 0;
    let mut total_bytes: u64 = 0;

    while read_exact_or_eof(&mut decoder, &mut header)? {
        if header.iter().all(|b| *b == 0) {
            zero_blocks = zero_blocks.saturating_add(1);
            if zero_blocks >= 2 {
                break;
            }
            continue;
        }
        zero_blocks = 0;
        let typeflag = header[156];
        let size = parse_tar_size(&header[124..136])?;
        if size > MAX_ARCHIVE_BYTES {
            return Err(format!("tar entry exceeds maximum allowed size: {size}"));
        }
        total_bytes = total_bytes
            .checked_add(size)
            .ok_or_else(|| "tar archive cumulative size overflow".to_string())?;
        if total_bytes > MAX_ARCHIVE_BYTES {
            return Err(format!(
                "tar archive exceeds maximum allowed cumulative size: {total_bytes}"
            ));
        }
        let size_usize =
            usize::try_from(size).map_err(|_| format!("tar entry size overflows usize: {size}"))?;
        let mut data = vec![0u8; size_usize];
        if size_usize > 0 && !read_exact_or_eof(&mut decoder, &mut data)? {
            return Err("truncated tar entry payload".into());
        }
        let rem = size_usize % BLOCK_SIZE;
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
                    extract_ustar_name(&header)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pax_parser_handles_malformed_lengths_and_non_ascii_without_panicking() {
        assert_eq!(parse_pax_path(b"1 x\n"), None);
        assert_eq!(parse_pax_path(b"2 x\n"), None);
        assert_eq!(parse_pax_path(b"999 path=foo\n"), None);
        // Non-ASCII multi-byte UTF-8 sequence where byte length != char length.
        let payload = "15 path=a/\u{00e9}.h\n".as_bytes();
        assert_eq!(parse_pax_path(payload), Some("a/\u{00e9}.h".to_string()));
        // Invalid UTF-8 bytes inside value must not panic.
        let bad_utf8 = b"12 path=\xff\xfe\xfd\n";
        assert!(parse_pax_path(bad_utf8).is_some());
    }

    #[test]
    fn gnu_ustar_header_ignores_bytes_in_prefix_field() {
        let mut header = [0u8; BLOCK_SIZE];
        header[..10].copy_from_slice(b"plain.cpp\0");
        header[257..263].copy_from_slice(b"ustar ");
        header[345..353].copy_from_slice(b"junk/dir");
        assert_eq!(extract_ustar_name(&header), "plain.cpp");

        header[257..263].copy_from_slice(b"ustar\0");
        assert_eq!(extract_ustar_name(&header), "junk/dir/plain.cpp");
    }

    #[test]
    fn sanitize_refuses_traversal_and_absolute_paths() {
        assert!(sanitize_relative_path("../escape.txt").is_err());
        assert!(sanitize_relative_path("a/../../escape.txt").is_err());
        assert!(sanitize_relative_path("/etc/passwd").is_err());
        assert_eq!(
            sanitize_relative_path("./rhino3dm-8.35.0/src/bindings/a.h").unwrap(),
            "rhino3dm-8.35.0/src/bindings/a.h"
        );
    }

    #[test]
    fn tar_size_rejects_base256_and_oversized_entries() {
        let mut base256 = [0u8; 12];
        base256[0] = 0x80;
        base256[11] = 1;
        assert!(parse_tar_size(&base256).is_err());

        // 256 MiB in octal exceeds MAX_ARCHIVE_BYTES (192 MiB).
        let huge = b"2000000000\0 ";
        let parsed = parse_tar_size(huge).unwrap();
        assert!(parsed > MAX_ARCHIVE_BYTES);

        // Actual archive with oversized header is refused before allocation.
        let mut header = [0u8; BLOCK_SIZE];
        header[..28].copy_from_slice(b"rhino3dm-8.35.0/src/a/huge.h");
        header[124..136].copy_from_slice(huge);
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        let tmp = std::env::temp_dir().join(format!("oversized-tar-{}.tar.gz", std::process::id()));
        {
            use flate2::{Compression, write::GzEncoder};
            use std::io::Write;
            let file = fs::File::create(&tmp).unwrap();
            let mut enc = GzEncoder::new(file, Compression::default());
            enc.write_all(&header).unwrap();
            enc.write_all(&[0u8; 1024]).unwrap();
            enc.finish().unwrap();
        }
        let err = visit_tar_gz(&tmp, |_, _, _| Ok(())).unwrap_err();
        let _ = fs::remove_file(&tmp);
        assert!(err.contains("exceeds maximum allowed size"), "{err}");
    }
}
