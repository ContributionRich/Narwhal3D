// SPDX-License-Identifier: GPL-3.0-or-later
//! The embedded payload: `NWSETUP1`, a file count, then per file a u32 path length, the
//! relative path (UTF-8, `/`-separated), a u64 length and the bytes. All little-endian.
use std::path::Path;

const MAGIC: &[u8; 8] = b"NWSETUP1";

/// A relative path made only of normal components: no root, drive, `.`, `..`, or `\`.
pub fn safe_relative(rel: &str) -> bool {
    !rel.is_empty()
        && rel.split('/').all(|part| {
            !part.is_empty() && part != "." && part != ".." && !part.contains(['\\', ':', '\0'])
        })
}

#[allow(dead_code)] // build.rs only
/// Every file under `dir`, sorted, as (`/`-separated relative path, bytes).
pub fn collect(dir: &Path) -> std::io::Result<Vec<(String, Vec<u8>)>> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                walk(root, &path, out)?;
            } else {
                let rel = path.strip_prefix(root).unwrap();
                let parts: Vec<String> = rel
                    .iter()
                    .map(|c| c.to_string_lossy().into_owned())
                    .collect();
                out.push((parts.join("/"), std::fs::read(&path)?));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

#[allow(dead_code)] // build.rs and tests
pub fn pack(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let mut out = MAGIC.to_vec();
    out.extend((files.len() as u32).to_le_bytes());
    for (rel, bytes) in files {
        if !safe_relative(rel) {
            return Err(format!("unsafe payload path {rel:?}"));
        }
        out.extend((rel.len() as u32).to_le_bytes());
        out.extend(rel.as_bytes());
        out.extend((bytes.len() as u64).to_le_bytes());
        out.extend(bytes);
    }
    Ok(out)
}

/// The files of a payload; refuses a truncated, trailing or unsafe one.
pub fn unpack(mut b: &[u8]) -> Result<Vec<(String, &[u8])>, String> {
    fn take<'a>(b: &mut &'a [u8], n: usize) -> Result<&'a [u8], String> {
        if b.len() < n {
            return Err("truncated payload".into());
        }
        let (head, rest) = b.split_at(n);
        *b = rest;
        Ok(head)
    }
    if take(&mut b, 8)? != MAGIC {
        return Err("not a Narwhal3D payload".into());
    }
    let count = u32::from_le_bytes(take(&mut b, 4)?.try_into().unwrap());
    let mut out = Vec::new();
    for _ in 0..count {
        let n = u32::from_le_bytes(take(&mut b, 4)?.try_into().unwrap()) as usize;
        let rel = std::str::from_utf8(take(&mut b, n)?).map_err(|_| "bad path".to_string())?;
        if !safe_relative(rel) {
            return Err(format!("unsafe payload path {rel:?}"));
        }
        let len = u64::from_le_bytes(take(&mut b, 8)?.try_into().unwrap());
        let len = usize::try_from(len).map_err(|_| "file too large".to_string())?;
        out.push((rel.to_string(), take(&mut b, len)?));
    }
    if !b.is_empty() {
        return Err("trailing bytes after payload".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let files = vec![
            ("a.exe".to_string(), vec![1, 2, 3]),
            ("lib/occt/TKernel.dll".to_string(), vec![]),
        ];
        let packed = pack(&files).unwrap();
        let got = unpack(&packed).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], ("a.exe".to_string(), &[1u8, 2, 3][..]));
        assert_eq!(got[1].0, "lib/occt/TKernel.dll");
        assert!(unpack(&packed[..packed.len() - 1]).is_err());
        let mut long = packed.clone();
        long.push(0);
        assert!(unpack(&long).is_err());
    }

    #[test]
    fn refuses_paths_that_leave_the_install_folder() {
        for bad in ["", "/x", "../x", "a/../x", "a//b", "C:x", "a\\b", "./a"] {
            assert!(!safe_relative(bad), "{bad:?}");
            assert!(pack(&[(bad.to_string(), vec![])]).is_err(), "{bad:?}");
        }
        assert!(safe_relative("bin/narwhal-host.exe"));
    }
}
