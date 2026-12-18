// SPDX-License-Identifier: GPL-3.0-or-later
//! Narrow Linux ELF64 dev-bundle rewriter. Adds a RW, non-executable LOAD by
//! repurposing a PT_NOTE (not PT_GNU_PROPERTY). Original LOADs and BSS stay intact.
//! Unsupported layouts fail closed. Staged copies only; not a release hardener.
use std::io::{Error, ErrorKind, Result};
fn bad(s: &str) -> Error {
    Error::new(ErrorKind::InvalidData, s)
}
fn u16at(b: &[u8], i: usize) -> Result<usize> {
    Ok(u16::from_le_bytes(
        b.get(i..i + 2)
            .ok_or_else(|| bad("ELF bounds"))?
            .try_into()
            .unwrap(),
    ) as usize)
}
fn u64at(b: &[u8], i: usize) -> Result<usize> {
    usize::try_from(u64::from_le_bytes(
        b.get(i..i + 8)
            .ok_or_else(|| bad("ELF bounds"))?
            .try_into()
            .unwrap(),
    ))
    .map_err(|_| bad("ELF overflow"))
}
fn put(b: &mut [u8], i: usize, n: usize) {
    b[i..i + 8].copy_from_slice(&(n as u64).to_le_bytes());
}
fn kind(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
pub fn patch(b: &mut Vec<u8>, path: &str) -> Result<()> {
    if b.get(..6) != Some(b"\x7fELF\x02\x01") || u16at(b, 18)? != 62 {
        return Err(bad("requires little-endian x86-64 ELF"));
    }
    let ph = u64at(b, 32)?;
    let pn = u16at(b, 56)?;
    if u16at(b, 54)? != 56 || ph.checked_add(pn * 56).is_none_or(|end| end > b.len()) {
        return Err(bad("program headers"));
    }
    let slots: Vec<_> = (0..pn).map(|n| ph + n * 56).collect();
    let dynamic = *slots
        .iter()
        .find(|&&i| kind(b, i) == 2)
        .ok_or_else(|| bad("no PT_DYNAMIC"))?;
    let note = *slots
        .iter()
        .find(|&&i| kind(b, i) == 4)
        .ok_or_else(|| bad("no reusable PT_NOTE; use external ELF packager"))?;
    let old_dyn = u64at(b, dynamic + 8)?;
    let dyn_len = u64at(b, dynamic + 32)?;
    let dyn_end = old_dyn
        .checked_add(dyn_len)
        .filter(|&e| e <= b.len())
        .ok_or_else(|| bad("dynamic bounds"))?;
    let mut entries = Vec::new();
    let mut str_addr = None;
    let mut str_size = None;
    for i in (old_dyn..dyn_end).step_by(16) {
        let tag = u64at(b, i)?;
        let val = u64at(b, i + 8)?;
        if tag == 0 {
            break;
        }
        if tag == 5 {
            str_addr = Some(val);
        }
        if tag == 10 {
            str_size = Some(val);
        }
        if tag != 15 && tag != 29 {
            entries.push((tag, val));
        }
    }
    let addr = str_addr.ok_or_else(|| bad("no STRTAB"))?;
    let size = str_size.ok_or_else(|| bad("no STRSZ"))?;
    let mut old_str = None;
    let mut max_end = 0;
    for &i in &slots {
        if kind(b, i) == 1 {
            let off = u64at(b, i + 8)?;
            let va = u64at(b, i + 16)?;
            let fs = u64at(b, i + 32)?;
            let ms = u64at(b, i + 40)?;
            max_end = max_end.max(va.checked_add(ms).ok_or_else(|| bad("LOAD overflow"))?);
            if addr >= va && addr.checked_add(size).is_some_and(|end| end <= va + fs) {
                old_str = Some(off + addr - va);
            }
        }
    }
    let old_str = old_str.ok_or_else(|| bad("unmapped STRTAB"))?;
    let strings = b
        .get(old_str..old_str + size)
        .ok_or_else(|| bad("string bounds"))?
        .to_vec();
    let start = (b.len() + 4095) & !4095;
    let va = (max_end + 4095) & !4095;
    b.resize(start, 0);
    b.extend(strings);
    b.extend(path.as_bytes());
    b.push(0);
    while !b.len().is_multiple_of(8) {
        b.push(0);
    }
    let dyn_start = b.len();
    for (tag, val) in &mut entries {
        if *tag == 5 {
            *val = va;
        }
        if *tag == 10 {
            *val = size + path.len() + 1;
        }
    }
    entries.push((29, size));
    entries.push((0, 0));
    for &(tag, val) in &entries {
        b.extend((tag as u64).to_le_bytes());
        b.extend((val as u64).to_le_bytes());
    }
    let new_size = b.len() - start;
    b[note..note + 56].fill(0);
    b[note..note + 4].copy_from_slice(&1u32.to_le_bytes());
    b[note + 4..note + 8].copy_from_slice(&6u32.to_le_bytes());
    put(b, note + 8, start);
    put(b, note + 16, va);
    put(b, note + 24, va);
    put(b, note + 32, new_size);
    put(b, note + 40, new_size);
    put(b, note + 48, 4096);
    put(b, dynamic + 8, dyn_start);
    put(b, dynamic + 16, va + dyn_start - start);
    put(b, dynamic + 24, va + dyn_start - start);
    put(b, dynamic + 32, entries.len() * 16);
    put(b, dynamic + 40, entries.len() * 16);
    // Keep LOAD entries in ascending virtual-address order as required by ELF.
    let load_slots: Vec<_> = slots.iter().copied().filter(|&i| kind(b, i) == 1).collect();
    let mut loads: Vec<_> = load_slots.iter().map(|&i| b[i..i + 56].to_vec()).collect();
    loads.sort_by_key(|h| u64at(h, 16).unwrap());
    for (&i, h) in load_slots.iter().zip(loads) {
        b[i..i + 56].copy_from_slice(&h);
    }
    // Keep readelf's section-based view consistent with the loader's segment view.
    let sh = u64at(b, 40)?;
    let sn = u16at(b, 60)?;
    if u16at(b, 58)? != 64 || sh.checked_add(sn * 64).is_none_or(|end| end > b.len()) {
        return Err(bad("section headers"));
    }
    for i in (sh..sh + sn * 64).step_by(64) {
        let off = u64at(b, i + 24)?;
        if off == old_dyn {
            put(b, i + 16, va + dyn_start - start);
            put(b, i + 24, dyn_start);
            put(b, i + 32, entries.len() * 16);
        }
        if off == old_str {
            put(b, i + 16, va);
            put(b, i + 24, start);
            put(b, i + 32, size + path.len() + 1);
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    #[test]
    fn rejects_non_elf() {
        assert!(super::patch(&mut vec![0; 64], "$ORIGIN").is_err());
    }
}

#[cfg(test)]
mod loader_tests {
    use super::*;
    use std::{fs, process::Command};
    #[test]
    fn patched_real_elf_executes_and_original_load_bytes_are_untouched() {
        let mut bytes = fs::read("/usr/bin/true").unwrap();
        let original = bytes.clone();
        let ph = u64at(&bytes, 32).unwrap();
        let pn = u16at(&bytes, 56).unwrap();
        let loads: Vec<_> = (0..pn)
            .map(|n| ph + n * 56)
            .filter(|&i| kind(&bytes, i) == 1)
            .map(|i| {
                (
                    u64at(&bytes, i + 8).unwrap(),
                    u64at(&bytes, i + 32).unwrap(),
                )
            })
            .collect();
        patch(&mut bytes, "$ORIGIN/../lib:$ORIGIN").unwrap();
        // Program/section header edits are intentional; runtime data/code are not.
        let sh = u64at(&original, 40).unwrap();
        let sn = u16at(&original, 60).unwrap();
        for (offset, len) in loads {
            for i in offset..offset + len {
                if i >= ph && i < ph + pn * 56 || i >= sh && i < sh + sn * 64 {
                    continue;
                }
                assert_eq!(bytes[i], original[i], "original mapped byte {i}");
            }
        }
        let dir = std::env::temp_dir().join(format!("narwhal ELF test {}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let exe = dir.join("true");
        fs::copy("/usr/bin/true", &exe).unwrap();
        fs::write(&exe, bytes).unwrap();
        let info = Command::new("/usr/bin/readelf")
            .arg("-d")
            .arg(&exe)
            .env_clear()
            .output()
            .unwrap();
        let dynamic = String::from_utf8(info.stdout).unwrap();
        let status = Command::new(&exe).env_clear().status().unwrap();
        fs::remove_file(&exe).unwrap();
        assert!(dynamic.contains("(RUNPATH)") && dynamic.contains("[$ORIGIN/../lib:$ORIGIN]"));
        fs::remove_dir_all(dir).unwrap();
        assert!(status.success());
    }
    #[test]
    fn missing_note_is_explicitly_unsupported() {
        let mut bytes = fs::read("/usr/bin/true").unwrap();
        let ph = u64at(&bytes, 32).unwrap();
        let pn = u16at(&bytes, 56).unwrap();
        for i in (ph..ph + pn * 56).step_by(56) {
            if kind(&bytes, i) == 4 {
                bytes[i..i + 4].fill(0);
            }
        }
        assert!(patch(&mut bytes, "$ORIGIN")
            .unwrap_err()
            .to_string()
            .contains("PT_NOTE"));
    }
}
