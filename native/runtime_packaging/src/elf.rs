// SPDX-License-Identifier: GPL-3.0-or-later
//! Functions an x86-64 Linux ELF file exports, read from the file's own dynamic symbol table.
//!
//! This is what `dlsym` can find in the installed runtime. Text that merely occurs somewhere in
//! the file, a declaration in a header, or an import the file does not define all do not count.

use std::collections::BTreeSet;

use crate::provenance::PackagingError;

const ELF_CLASS_64: u8 = 2;
const ELF_LITTLE_ENDIAN: u8 = 1;
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;
const SHT_DYNSYM: u32 = 11;
const SECTION_HEADER_SIZE: usize = 64;
const SYMBOL_SIZE: usize = 24;

fn malformed(what: &str) -> PackagingError {
    PackagingError::IncompatibleArtifact(format!("runtime binary is not a usable ELF file: {what}"))
}

fn bytes_at<'a>(
    data: &'a [u8],
    offset: u64,
    len: u64,
    what: &str,
) -> Result<&'a [u8], PackagingError> {
    let start = usize::try_from(offset).ok();
    let end = offset
        .checked_add(len)
        .and_then(|end| usize::try_from(end).ok());
    match (start, end) {
        (Some(start), Some(end)) => data.get(start..end),
        _ => None,
    }
    .ok_or_else(|| malformed(&format!("truncated {what}")))
}

fn number<const N: usize>(
    data: &[u8],
    offset: usize,
    what: &str,
) -> Result<[u8; N], PackagingError> {
    data.get(offset..)
        .and_then(|rest| rest.get(..N))
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| malformed(&format!("truncated {what}")))
}

fn u16_at(data: &[u8], offset: usize, what: &str) -> Result<u16, PackagingError> {
    number(data, offset, what).map(u16::from_le_bytes)
}

fn u32_at(data: &[u8], offset: usize, what: &str) -> Result<u32, PackagingError> {
    number(data, offset, what).map(u32::from_le_bytes)
}

fn u64_at(data: &[u8], offset: usize, what: &str) -> Result<u64, PackagingError> {
    number(data, offset, what).map(u64::from_le_bytes)
}

/// Names of the global or weak functions `data` defines and exports.
pub fn exported_functions(data: &[u8]) -> Result<BTreeSet<String>, PackagingError> {
    if data.get(..4) != Some(b"\x7fELF".as_slice()) {
        return Err(malformed("no ELF header"));
    }
    let kind = u16_at(data, 16, "header")?;
    let machine = u16_at(data, 18, "header")?;
    if data.get(4) != Some(&ELF_CLASS_64)
        || data.get(5) != Some(&ELF_LITTLE_ENDIAN)
        || machine != EM_X86_64
        || !matches!(kind, ET_EXEC | ET_DYN)
    {
        return Err(malformed("not an x86-64 executable"));
    }
    let table_offset = u64_at(data, 40, "header")?;
    let entry_size = usize::from(u16_at(data, 58, "header")?);
    let count = usize::from(u16_at(data, 60, "header")?);
    if count == 0 || entry_size != SECTION_HEADER_SIZE {
        return Err(malformed("no section table"));
    }
    let table = bytes_at(
        data,
        table_offset,
        (count * entry_size) as u64,
        "section table",
    )?;
    let sections: Vec<&[u8]> = table.chunks_exact(entry_size).collect();
    let content = |section: &[u8], what: &str| {
        let offset = u64_at(section, 24, "section header")?;
        let size = u64_at(section, 32, "section header")?;
        bytes_at(data, offset, size, what)
    };
    let mut dynamic = None;
    for section in &sections {
        if u32_at(section, 4, "section header")? == SHT_DYNSYM {
            dynamic = Some(*section);
            break;
        }
    }
    let dynamic = dynamic.ok_or_else(|| malformed("no dynamic symbol table"))?;
    let names = usize::try_from(u32_at(dynamic, 40, "section header")?)
        .ok()
        .and_then(|index| sections.get(index))
        .ok_or_else(|| malformed("no dynamic symbol names"))?;
    let names = content(names, "dynamic symbol names")?;
    let symbols = content(dynamic, "dynamic symbol table")?;
    if symbols.len() % SYMBOL_SIZE != 0 {
        return Err(malformed("truncated dynamic symbol table"));
    }

    let mut exported = BTreeSet::new();
    for symbol in symbols.chunks_exact(SYMBOL_SIZE) {
        let name = u32_at(symbol, 0, "dynamic symbol")?;
        let section = u16_at(symbol, 6, "dynamic symbol")?;
        let info = symbol.get(4).copied().unwrap_or(0);
        let visibility = symbol.get(5).copied().unwrap_or(0) & 3;
        let function = info & 15 == 2;
        let global_or_weak = matches!(info >> 4, 1 | 2);
        let default_or_protected = matches!(visibility, 0 | 3);
        if section == 0 || !function || !global_or_weak || !default_or_protected {
            continue;
        }
        let name = usize::try_from(name)
            .ok()
            .and_then(|start| names.get(start..))
            .and_then(|rest| rest.split(|byte| *byte == 0).next())
            .ok_or_else(|| malformed("dynamic symbol name out of range"))?;
        exported.insert(String::from_utf8_lossy(name).into_owned());
    }
    Ok(exported)
}
