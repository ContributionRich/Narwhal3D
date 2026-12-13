//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure `.3dm` `TCODE_LINETYPE_TABLE` extraction, validation, UUID/name reading,
//! and splicing for wrapper-free `Purge Linetypes` and single-step Undo/Redo.
//!
//! MEASURED (rhino3dm 8.35): indexing `File3dm.Linetypes[i]` creates a Python
//! `Linetype` wrapper whose release segfaults the process at shutdown. Reading
//! linetype UUIDs/names and snapshotting/restoring the `TCODE_LINETYPE_TABLE`
//! chunk directly from the openNURBS `.3dm` byte stream avoids ever creating a
//! Python `Linetype` wrapper while preserving every field openNURBS saves.

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;

const OK: i32 = 0;
const ERR_SHORT: i32 = 1;
const ERR_INVALID: i32 = -1;

/// OURS: Conservative admission caps for `.3dm` archive and linetype table inputs.
pub const MAX_ARCHIVE_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_TABLE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_LINETYPES: usize = 65_536;
const MAX_TOP_LEVEL_CHUNKS: usize = 256;
const MAX_INNER_CHUNKS: usize = 64;
const MAX_NAME_CHARS: usize = 4_096;

const SIGNATURE: &[u8; 24] = b"3D Geometry File Format ";
const TCODE_SHORT: u32 = 0x8000_0000;
const TCODE_ENDOFFILE: u32 = 0x0000_7FFF;
const TCODE_ENDOFTABLE: u32 = 0xFFFF_FFFF;
const TCODE_LINETYPE_TABLE: u32 = 0x1000_0023;
const TCODE_LINETYPE_RECORD: u32 = 0x2000_8078;
const TCODE_OPENNURBS_CLASS: u32 = 0x0002_7FFA;
const TCODE_OPENNURBS_CLASS_DATA: u32 = 0x0002_FFFC;
const TCODE_ANONYMOUS_CHUNK: u32 = 0x4000_8000;
const TCODE_MODEL_COMPONENT_CHUNK: u32 = 0x4000_8002;

/// Canonical empty `TCODE_LINETYPE_TABLE` chunk for archive version >= 50
/// (8-byte chunk lengths: table header + `TCODE_ENDOFTABLE`).
pub const EMPTY_LINETYPE_TABLE_V50: [u8; 24] = [
    0x23, 0x00, 0x00, 0x10, // TCODE_LINETYPE_TABLE (0x1000_0023)
    0x0C, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // length = 12
    0xFF, 0xFF, 0xFF, 0xFF, // TCODE_ENDOFTABLE (0xFFFF_FFFF)
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // short value = 0
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ArchiveHeader {
    /// 4 for archive versions below 50, else 8 (openNURBS `SizeofChunkLength`).
    length_size: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chunk {
    tcode: u32,
    start: usize,
    data: usize,
    end: usize,
    is_long: bool,
}

/// Decoded identity fields for one `TCODE_LINETYPE_RECORD`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinetypeEntry {
    /// Raw 16-byte `ON_UUID` in openNURBS / Windows little-endian byte order.
    pub uuid_le: [u8; 16],
    /// Table index stored in `ON_ModelComponent`, if present.
    pub index: Option<i32>,
    /// Linetype name decoded from UTF-16LE `ON_wString`.
    pub name: String,
}

fn ranges_overlap<T, U>(a: *const T, a_len: usize, b: *const U, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(size_of::<T>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(size_of::<U>()) else {
        return true;
    };
    let a0 = a as usize;
    let b0 = b as usize;
    let (Some(a1), Some(b1)) = (a0.checked_add(a_bytes), b0.checked_add(b_bytes)) else {
        return true;
    };
    a0 < b1 && b0 < a1
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = bytes.get(offset..end)?;
    let arr: [u8; 4] = slice.try_into().ok()?;
    Some(u32::from_le_bytes(arr))
}

fn read_i32_le(bytes: &[u8], offset: usize) -> Option<i32> {
    let end = offset.checked_add(4)?;
    let slice = bytes.get(offset..end)?;
    let arr: [u8; 4] = slice.try_into().ok()?;
    Some(i32::from_le_bytes(arr))
}

fn read_i64_le(bytes: &[u8], offset: usize) -> Option<i64> {
    let end = offset.checked_add(8)?;
    let slice = bytes.get(offset..end)?;
    let arr: [u8; 8] = slice.try_into().ok()?;
    Some(i64::from_le_bytes(arr))
}

fn read_archive_header(bytes: &[u8]) -> Option<ArchiveHeader> {
    if bytes.len() < 32 || bytes.len() > MAX_ARCHIVE_BYTES {
        return None;
    }
    if bytes.get(..24)? != SIGNATURE {
        return None;
    }
    let digits = std::str::from_utf8(bytes.get(24..32)?)
        .ok()?
        .trim_start_matches(' ');
    let version: u32 = digits.parse().ok()?;
    if version < 2 {
        return None;
    }
    Some(ArchiveHeader {
        length_size: if version < 50 { 4 } else { 8 },
    })
}

fn read_chunk(bytes: &[u8], length_size: usize, start: usize, limit: usize) -> Option<Chunk> {
    let header_size = 4usize.checked_add(length_size)?;
    let data = start.checked_add(header_size)?;
    if data > limit || limit > bytes.len() {
        return None;
    }
    let tcode = read_u32_le(bytes, start)?;
    let value: i64 = if length_size == 8 {
        read_i64_le(bytes, start + 4)?
    } else {
        let raw = read_u32_le(bytes, start + 4)?;
        if tcode & TCODE_SHORT != 0 {
            i64::from(raw as i32)
        } else {
            i64::from(raw)
        }
    };
    let is_long = (tcode & TCODE_SHORT == 0) && value >= 0;
    let end = if is_long {
        let len = usize::try_from(value).ok()?;
        let end = data.checked_add(len)?;
        if end > limit {
            return None;
        }
        end
    } else {
        data
    };
    Some(Chunk {
        tcode,
        start,
        data,
        end,
        is_long,
    })
}

fn locate_table_and_eof(archive: &[u8]) -> Option<(ArchiveHeader, Chunk, Chunk)> {
    let header = read_archive_header(archive)?;
    let mut position = 32usize;
    let mut table: Option<Chunk> = None;
    let mut eof: Option<Chunk> = None;

    for _ in 0..MAX_TOP_LEVEL_CHUNKS {
        if position >= archive.len() {
            break;
        }
        let chunk = read_chunk(archive, header.length_size, position, archive.len())?;
        match chunk.tcode {
            TCODE_LINETYPE_TABLE => {
                if !chunk.is_long || table.is_some() {
                    return None;
                }
                table = Some(chunk);
            }
            TCODE_ENDOFFILE => {
                if !chunk.is_long || chunk.end.checked_sub(chunk.data)? != header.length_size {
                    return None;
                }
                eof = Some(chunk);
                break;
            }
            _ => {}
        }
        if chunk.end <= position {
            return None;
        }
        position = chunk.end;
    }

    let table = table?;
    let eof = eof?;
    if table.end > eof.start {
        return None;
    }
    Some((header, table, eof))
}

fn find_child_chunk(
    bytes: &[u8],
    length_size: usize,
    start: usize,
    limit: usize,
    wanted: u32,
) -> Option<Chunk> {
    let mut pos = start;
    for _ in 0..MAX_INNER_CHUNKS {
        if pos >= limit {
            break;
        }
        let chunk = read_chunk(bytes, length_size, pos, limit)?;
        if chunk.tcode == wanted && chunk.is_long {
            return Some(chunk);
        }
        if chunk.end <= pos {
            return None;
        }
        pos = chunk.end;
    }
    None
}

fn parse_model_component(mc: &[u8]) -> Option<LinetypeEntry> {
    // ON_ModelComponent::WriteModelComponentAttributes:
    // major(u32 LE), minor(u32 LE), then boolean-gated fields:
    // type(u32), id(16-byte ON_UUID), parent_id(16-byte ON_UUID),
    // index(i32), name(u32 char count + UTF-16LE code units).
    let major = read_u32_le(mc, 0)?;
    let _minor = read_u32_le(mc, 4)?;
    if major != 1 {
        return None;
    }
    let mut p = 8usize;

    // bWriteType
    let has_type = *mc.get(p)?;
    p = p.checked_add(1)?;
    if has_type != 0 {
        p = p.checked_add(4)?;
    }

    // bWriteId (required for table-resident linetypes)
    let has_id = *mc.get(p)?;
    p = p.checked_add(1)?;
    if has_id == 0 {
        return None;
    }
    let id_end = p.checked_add(16)?;
    let uuid_le: [u8; 16] = mc.get(p..id_end)?.try_into().ok()?;
    p = id_end;

    // bWriteParentId
    let has_parent = *mc.get(p)?;
    p = p.checked_add(1)?;
    if has_parent != 0 {
        p = p.checked_add(16)?;
    }

    // bWriteIndex
    let has_index = *mc.get(p)?;
    p = p.checked_add(1)?;
    let index = if has_index != 0 {
        let idx = read_i32_le(mc, p)?;
        p = p.checked_add(4)?;
        Some(idx)
    } else {
        None
    };

    // bWriteName
    let has_name = *mc.get(p)?;
    p = p.checked_add(1)?;
    let name = if has_name != 0 {
        let count = usize::try_from(read_u32_le(mc, p)?).ok()?;
        p = p.checked_add(4)?;
        if count > MAX_NAME_CHARS {
            return None;
        }
        let byte_len = count.checked_mul(2)?;
        let raw = mc.get(p..p.checked_add(byte_len)?)?;
        let mut units = Vec::with_capacity(count);
        for pair in raw.chunks_exact(2) {
            units.push(u16::from_le_bytes([pair[0], pair[1]]));
        }
        while units.last() == Some(&0) {
            units.pop();
        }
        String::from_utf16(&units).ok()?
    } else {
        String::new()
    };

    Some(LinetypeEntry {
        uuid_le,
        index,
        name,
    })
}

fn parse_linetype_record(record: &[u8], length_size: usize) -> Option<LinetypeEntry> {
    let class_chunk =
        find_child_chunk(record, length_size, 0, record.len(), TCODE_OPENNURBS_CLASS)?;
    let data_chunk = find_child_chunk(
        record,
        length_size,
        class_chunk.data,
        class_chunk.end,
        TCODE_OPENNURBS_CLASS_DATA,
    )?;
    let lt_chunk = find_child_chunk(
        record,
        length_size,
        data_chunk.data,
        data_chunk.end,
        TCODE_ANONYMOUS_CHUNK,
    )?;
    // ON_Linetype::Write begins with major(u32 LE), minor(u32 LE).
    let major = read_u32_le(record, lt_chunk.data)?;
    let _minor = read_u32_le(record, lt_chunk.data.checked_add(4)?)?;
    if major < 2 {
        return None;
    }
    let inner_start = lt_chunk.data.checked_add(8)?;
    let mc_chunk = find_child_chunk(
        record,
        length_size,
        inner_start,
        lt_chunk.end,
        TCODE_MODEL_COMPONENT_CHUNK,
    )?;
    let mc_slice = record.get(mc_chunk.data..mc_chunk.end)?;
    parse_model_component(mc_slice)
}

/// Detect the chunk length width (8 for v>=50, 4 for v<50) of a standalone
/// `TCODE_LINETYPE_TABLE` chunk slice and validate its entire contents.
fn parse_table_chunk_with_length_size(
    table_chunk: &[u8],
    length_size: usize,
) -> Option<Vec<LinetypeEntry>> {
    if table_chunk.len() > MAX_TABLE_BYTES {
        return None;
    }
    let outer = read_chunk(table_chunk, length_size, 0, table_chunk.len())?;
    if outer.tcode != TCODE_LINETYPE_TABLE || !outer.is_long || outer.end != table_chunk.len() {
        return None;
    }
    let mut entries = Vec::new();
    let mut pos = outer.data;
    let mut saw_end = false;
    while pos < outer.end {
        let child = read_chunk(table_chunk, length_size, pos, outer.end)?;
        if child.tcode == TCODE_ENDOFTABLE {
            if child.end != outer.end {
                return None;
            }
            saw_end = true;
            break;
        }
        if child.tcode != TCODE_LINETYPE_RECORD || !child.is_long {
            return None;
        }
        if entries.len() >= MAX_LINETYPES {
            return None;
        }
        let rec_slice = table_chunk.get(child.data..child.end)?;
        entries.push(parse_linetype_record(rec_slice, length_size)?);
        if child.end <= pos {
            return None;
        }
        pos = child.end;
    }
    if !saw_end {
        return None;
    }
    Some(entries)
}

/// Validate a standalone `TCODE_LINETYPE_TABLE` chunk and parse every linetype entry.
///
/// Tries v>=50 (8-byte chunk lengths, standard for openNURBS 5..8) first, then v<50.
pub fn parse_linetype_table_chunk(table_chunk: &[u8]) -> Option<Vec<LinetypeEntry>> {
    parse_table_chunk_with_length_size(table_chunk, 8)
        .or_else(|| parse_table_chunk_with_length_size(table_chunk, 4))
}

/// Extract and validate the raw `TCODE_LINETYPE_TABLE` chunk bytes from a `.3dm` archive.
pub fn extract_linetype_table(archive: &[u8]) -> Option<&[u8]> {
    let (header, table, _eof) = locate_table_and_eof(archive)?;
    let slice = archive.get(table.start..table.end)?;
    parse_table_chunk_with_length_size(slice, header.length_size)?;
    Some(slice)
}

/// Replace the `TCODE_LINETYPE_TABLE` chunk in `archive` with `new_table` and
/// update the `TCODE_ENDOFFILE` archive-size payload.
pub fn splice_linetype_table(archive: &[u8], new_table: &[u8]) -> Option<Vec<u8>> {
    let (header, table, eof) = locate_table_and_eof(archive)?;
    parse_table_chunk_with_length_size(new_table, header.length_size)?;

    let old_table_len = table.end.checked_sub(table.start)?;
    let prefix_len = table.start;
    let suffix_len = archive.len().checked_sub(table.end)?;
    let new_total = prefix_len
        .checked_add(new_table.len())?
        .checked_add(suffix_len)?;
    if new_total > MAX_ARCHIVE_BYTES {
        return None;
    }

    let mut out = Vec::with_capacity(new_total);
    out.extend_from_slice(archive.get(..table.start)?);
    out.extend_from_slice(new_table);
    out.extend_from_slice(archive.get(table.end..)?);

    let eof_data = eof
        .data
        .checked_sub(old_table_len)?
        .checked_add(new_table.len())?;
    let eof_end = eof_data.checked_add(header.length_size)?;
    let target = out.get_mut(eof_data..eof_end)?;
    if header.length_size == 8 {
        let total_u64 = u64::try_from(new_total).ok()?;
        target.copy_from_slice(&total_u64.to_le_bytes());
    } else {
        let total_u32 = u32::try_from(new_total).ok()?;
        target.copy_from_slice(&total_u32.to_le_bytes());
    }
    Some(out)
}

/// Extract the validated `TCODE_LINETYPE_TABLE` chunk from a `.3dm` archive.
///
/// Returns `0` on success, `1` if `out_cap` is smaller than required (writing
/// required length to `*out_len` without touching `out_table`), or `-1` on error.
///
/// # Safety
/// Input and output spans must be valid for their respective lengths and disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_linetype_table_extract_v1(
    archive: *const u8,
    archive_len: usize,
    out_table: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    if archive_len > MAX_ARCHIVE_BYTES || out_cap > MAX_TABLE_BYTES {
        return ERR_INVALID;
    }
    if out_len.is_null() || !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    let Some(archive_slice) = (unsafe { checked_slice(archive, archive_len) }) else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(out_table.cast_const(), out_cap) {
        return ERR_INVALID;
    }
    if ranges_overlap(archive, archive_len, out_table.cast_const(), out_cap)
        || ranges_overlap(archive, archive_len, out_len.cast_const(), 1)
        || ranges_overlap(out_table.cast_const(), out_cap, out_len.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(table) = extract_linetype_table(archive_slice) else {
        return ERR_INVALID;
    };
    unsafe {
        *out_len = table.len();
    }
    if out_cap < table.len() {
        return ERR_SHORT;
    }
    if !table.is_empty() {
        unsafe {
            std::ptr::copy_nonoverlapping(table.as_ptr(), out_table, table.len());
        }
    }
    OK
}

/// Validate a standalone `TCODE_LINETYPE_TABLE` chunk.
///
/// Returns `0` if valid, `-1` otherwise.
///
/// # Safety
/// `table` must reference `table_len` readable bytes when `table_len > 0`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_linetype_table_validate_v1(
    table: *const u8,
    table_len: usize,
) -> i32 {
    if table_len > MAX_TABLE_BYTES {
        return ERR_INVALID;
    }
    let Some(table_slice) = (unsafe { checked_slice(table, table_len) }) else {
        return ERR_INVALID;
    };
    if parse_linetype_table_chunk(table_slice).is_some() {
        OK
    } else {
        ERR_INVALID
    }
}

/// Read all linetype UUIDs (16 raw little-endian bytes each) in table order from
/// a validated `TCODE_LINETYPE_TABLE` chunk.
///
/// `*out_count` receives the number of linetypes; required output capacity is
/// `(*out_count) * 16` bytes.
///
/// # Safety
/// Input and output spans must be valid and disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_linetype_table_ids_v1(
    table: *const u8,
    table_len: usize,
    out_ids: *mut u8,
    out_cap: usize,
    out_count: *mut usize,
) -> i32 {
    if table_len > MAX_TABLE_BYTES || out_cap > MAX_LINETYPES * 16 {
        return ERR_INVALID;
    }
    if out_count.is_null() || !raw_span_is_valid(out_count.cast_const(), 1) {
        return ERR_INVALID;
    }
    let Some(table_slice) = (unsafe { checked_slice(table, table_len) }) else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(out_ids.cast_const(), out_cap) {
        return ERR_INVALID;
    }
    if ranges_overlap(table, table_len, out_ids.cast_const(), out_cap)
        || ranges_overlap(table, table_len, out_count.cast_const(), 1)
        || ranges_overlap(out_ids.cast_const(), out_cap, out_count.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(entries) = parse_linetype_table_chunk(table_slice) else {
        return ERR_INVALID;
    };
    let Some(required_bytes) = entries.len().checked_mul(16) else {
        return ERR_INVALID;
    };
    unsafe {
        *out_count = entries.len();
    }
    if out_cap < required_bytes {
        return ERR_SHORT;
    }
    for (idx, entry) in entries.iter().enumerate() {
        unsafe {
            std::ptr::copy_nonoverlapping(entry.uuid_le.as_ptr(), out_ids.add(idx * 16), 16);
        }
    }
    OK
}

/// Read all linetype names (UTF-8, each terminated by `\0`) in table order from
/// a validated `TCODE_LINETYPE_TABLE` chunk.
///
/// # Safety
/// Input and output spans must be valid and disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_linetype_table_names_v1(
    table: *const u8,
    table_len: usize,
    out_buf: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    if table_len > MAX_TABLE_BYTES || out_cap > MAX_TABLE_BYTES {
        return ERR_INVALID;
    }
    if out_len.is_null() || !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    let Some(table_slice) = (unsafe { checked_slice(table, table_len) }) else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(out_buf.cast_const(), out_cap) {
        return ERR_INVALID;
    }
    if ranges_overlap(table, table_len, out_buf.cast_const(), out_cap)
        || ranges_overlap(table, table_len, out_len.cast_const(), 1)
        || ranges_overlap(out_buf.cast_const(), out_cap, out_len.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(entries) = parse_linetype_table_chunk(table_slice) else {
        return ERR_INVALID;
    };
    let mut encoded = Vec::new();
    for entry in &entries {
        if entry.name.as_bytes().contains(&0) {
            return ERR_INVALID;
        }
        encoded.extend_from_slice(entry.name.as_bytes());
        encoded.push(0);
    }
    unsafe {
        *out_len = encoded.len();
    }
    if out_cap < encoded.len() {
        return ERR_SHORT;
    }
    if !encoded.is_empty() {
        unsafe {
            std::ptr::copy_nonoverlapping(encoded.as_ptr(), out_buf, encoded.len());
        }
    }
    OK
}

/// Splice a validated `TCODE_LINETYPE_TABLE` chunk into a `.3dm` archive and
/// update its `TCODE_ENDOFFILE` archive size.
///
/// # Safety
/// All input and output spans must be valid and disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_linetype_table_splice_v1(
    archive: *const u8,
    archive_len: usize,
    table: *const u8,
    table_len: usize,
    out_archive: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    if archive_len > MAX_ARCHIVE_BYTES || table_len > MAX_TABLE_BYTES || out_cap > MAX_ARCHIVE_BYTES
    {
        return ERR_INVALID;
    }
    if out_len.is_null() || !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    let Some(archive_slice) = (unsafe { checked_slice(archive, archive_len) }) else {
        return ERR_INVALID;
    };
    let Some(table_slice) = (unsafe { checked_slice(table, table_len) }) else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(out_archive.cast_const(), out_cap) {
        return ERR_INVALID;
    }
    if ranges_overlap(archive, archive_len, out_archive.cast_const(), out_cap)
        || ranges_overlap(table, table_len, out_archive.cast_const(), out_cap)
        || ranges_overlap(archive, archive_len, out_len.cast_const(), 1)
        || ranges_overlap(table, table_len, out_len.cast_const(), 1)
        || ranges_overlap(out_archive.cast_const(), out_cap, out_len.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(spliced) = splice_linetype_table(archive_slice, table_slice) else {
        return ERR_INVALID;
    };
    unsafe {
        *out_len = spliced.len();
    }
    if out_cap < spliced.len() {
        return ERR_SHORT;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(spliced.as_ptr(), out_archive, spliced.len());
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_long_chunk(buf: &mut Vec<u8>, tcode: u32, payload: &[u8]) {
        buf.extend_from_slice(&tcode.to_le_bytes());
        buf.extend_from_slice(&(payload.len() as i64).to_le_bytes());
        buf.extend_from_slice(payload);
    }

    fn build_linetype_record(uuid_le: [u8; 16], index: i32, name: &str) -> Vec<u8> {
        let mut mc = Vec::new();
        mc.extend_from_slice(&1u32.to_le_bytes()); // major
        mc.extend_from_slice(&0u32.to_le_bytes()); // minor
        mc.push(0); // bWriteType
        mc.push(1); // bWriteId
        mc.extend_from_slice(&uuid_le);
        mc.push(0); // bWriteParentId
        mc.push(1); // bWriteIndex
        mc.extend_from_slice(&index.to_le_bytes());
        mc.push(1); // bWriteName
        let utf16: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        mc.extend_from_slice(&(utf16.len() as u32).to_le_bytes());
        for unit in utf16 {
            mc.extend_from_slice(&unit.to_le_bytes());
        }
        mc.extend_from_slice(&0u32.to_le_bytes()); // crc placeholder

        let mut lt_body = Vec::new();
        lt_body.extend_from_slice(&2u32.to_le_bytes()); // ON_Linetype major=2
        lt_body.extend_from_slice(&3u32.to_le_bytes()); // minor=3
        push_long_chunk(&mut lt_body, TCODE_MODEL_COMPONENT_CHUNK, &mc);

        let mut class_data = Vec::new();
        push_long_chunk(&mut class_data, TCODE_ANONYMOUS_CHUNK, &lt_body);

        let mut class_body = Vec::new();
        push_long_chunk(&mut class_body, TCODE_OPENNURBS_CLASS_DATA, &class_data);

        let mut rec = Vec::new();
        push_long_chunk(&mut rec, TCODE_OPENNURBS_CLASS, &class_body);
        rec
    }

    fn build_table_chunk(entries: &[([u8; 16], i32, &str)]) -> Vec<u8> {
        let mut body = Vec::new();
        for &(uuid_le, idx, name) in entries {
            let rec = build_linetype_record(uuid_le, idx, name);
            push_long_chunk(&mut body, TCODE_LINETYPE_RECORD, &rec);
        }
        body.extend_from_slice(&TCODE_ENDOFTABLE.to_le_bytes());
        body.extend_from_slice(&0i64.to_le_bytes());
        let mut table = Vec::new();
        push_long_chunk(&mut table, TCODE_LINETYPE_TABLE, &body);
        table
    }

    fn build_archive(table_chunk: &[u8]) -> Vec<u8> {
        let mut archive = Vec::new();
        archive.extend_from_slice(SIGNATURE);
        archive.extend_from_slice(b"      80");
        // Dummy properties table before linetype table.
        push_long_chunk(
            &mut archive,
            0x1000_0014,
            &[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0],
        );
        archive.extend_from_slice(table_chunk);
        // Dummy layer table after linetype table.
        push_long_chunk(
            &mut archive,
            0x1000_0011,
            &[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0],
        );
        let total_len = archive.len() + 12 + 8;
        push_long_chunk(
            &mut archive,
            TCODE_ENDOFFILE,
            &(total_len as u64).to_le_bytes(),
        );
        archive
    }

    #[test]
    fn empty_table_constant_validates_and_extracts_zero_entries() {
        let entries = parse_linetype_table_chunk(&EMPTY_LINETYPE_TABLE_V50).expect("empty valid");
        assert!(entries.is_empty());
        let archive = build_archive(&EMPTY_LINETYPE_TABLE_V50);
        let extracted = extract_linetype_table(&archive).expect("extract empty");
        assert_eq!(extracted, &EMPTY_LINETYPE_TABLE_V50);
    }

    #[test]
    fn extract_parse_and_splice_round_trip_preserves_ids_and_eof_length() {
        let id_a = [1u8; 16];
        let id_b = [2u8; 16];
        let id_c = [3u8; 16];
        let id_d = [4u8; 16];
        let full_table = build_table_chunk(&[
            (id_a, 0, "Dashed"),
            (id_b, 1, "Dots"),
            (id_c, 2, "Center"),
            (id_d, 3, "Border"),
        ]);
        let pruned_table = build_table_chunk(&[(id_a, 0, "Dashed"), (id_c, 1, "Center")]);

        let full_archive = build_archive(&full_table);
        let pruned_archive = build_archive(&pruned_table);

        let extracted = extract_linetype_table(&full_archive).expect("extract full");
        assert_eq!(extracted, full_table.as_slice());

        let parsed = parse_linetype_table_chunk(extracted).expect("parse full");
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].uuid_le, id_a);
        assert_eq!(parsed[0].name, "Dashed");
        assert_eq!(parsed[2].uuid_le, id_c);
        assert_eq!(parsed[2].name, "Center");

        let restored = splice_linetype_table(&pruned_archive, extracted).expect("splice");
        assert_eq!(restored, full_archive);

        // Splicing empty table works too and updates EOF length accurately.
        let emptied =
            splice_linetype_table(&full_archive, &EMPTY_LINETYPE_TABLE_V50).expect("empty");
        assert_eq!(emptied, build_archive(&EMPTY_LINETYPE_TABLE_V50));
    }

    #[test]
    fn malformed_tables_and_archives_are_rejected() {
        assert!(parse_linetype_table_chunk(&[]).is_none());
        assert!(parse_linetype_table_chunk(&EMPTY_LINETYPE_TABLE_V50[..20]).is_none());

        let mut bad_tcode = EMPTY_LINETYPE_TABLE_V50;
        bad_tcode[0] = 0x24;
        assert!(parse_linetype_table_chunk(&bad_tcode).is_none());

        let mut trailing = EMPTY_LINETYPE_TABLE_V50.to_vec();
        trailing.push(0);
        assert!(parse_linetype_table_chunk(&trailing).is_none());

        assert!(extract_linetype_table(b"not a 3dm archive").is_none());
        assert!(splice_linetype_table(b"not a 3dm", &EMPTY_LINETYPE_TABLE_V50).is_none());
    }

    #[test]
    fn ffi_contracts_short_buffer_errors_and_success() {
        let id_a = [0x11u8; 16];
        let id_b = [0x22u8; 16];
        let table = build_table_chunk(&[(id_a, 0, "Alpha"), (id_b, 1, "Beta")]);
        let archive = build_archive(&table);

        // Extract: size query -> OK
        let mut out_len = 0usize;
        let rc_short = unsafe {
            narwhal_pure_core_linetype_table_extract_v1(
                archive.as_ptr(),
                archive.len(),
                std::ptr::null_mut(),
                0,
                &mut out_len,
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        assert_eq!(out_len, table.len());

        let mut extracted = vec![0xAAu8; table.len()];
        let rc_ok = unsafe {
            narwhal_pure_core_linetype_table_extract_v1(
                archive.as_ptr(),
                archive.len(),
                extracted.as_mut_ptr(),
                extracted.len(),
                &mut out_len,
            )
        };
        assert_eq!(rc_ok, OK);
        assert_eq!(extracted, table);

        // Validate
        assert_eq!(
            unsafe { narwhal_pure_core_linetype_table_validate_v1(table.as_ptr(), table.len()) },
            OK
        );
        assert_eq!(
            unsafe { narwhal_pure_core_linetype_table_validate_v1(table.as_ptr(), 4) },
            ERR_INVALID
        );

        // IDs
        let mut count = 0usize;
        assert_eq!(
            unsafe {
                narwhal_pure_core_linetype_table_ids_v1(
                    table.as_ptr(),
                    table.len(),
                    std::ptr::null_mut(),
                    0,
                    &mut count,
                )
            },
            ERR_SHORT
        );
        assert_eq!(count, 2);
        let mut ids_buf = [0u8; 32];
        assert_eq!(
            unsafe {
                narwhal_pure_core_linetype_table_ids_v1(
                    table.as_ptr(),
                    table.len(),
                    ids_buf.as_mut_ptr(),
                    ids_buf.len(),
                    &mut count,
                )
            },
            OK
        );
        assert_eq!(&ids_buf[..16], &id_a);
        assert_eq!(&ids_buf[16..32], &id_b);

        // Names
        let mut names_len = 0usize;
        assert_eq!(
            unsafe {
                narwhal_pure_core_linetype_table_names_v1(
                    table.as_ptr(),
                    table.len(),
                    std::ptr::null_mut(),
                    0,
                    &mut names_len,
                )
            },
            ERR_SHORT
        );
        let mut names_buf = vec![0u8; names_len];
        assert_eq!(
            unsafe {
                narwhal_pure_core_linetype_table_names_v1(
                    table.as_ptr(),
                    table.len(),
                    names_buf.as_mut_ptr(),
                    names_buf.len(),
                    &mut names_len,
                )
            },
            OK
        );
        assert_eq!(names_buf, b"Alpha\0Beta\0");

        // Splice
        let empty_archive = build_archive(&EMPTY_LINETYPE_TABLE_V50);
        let mut spliced_len = 0usize;
        assert_eq!(
            unsafe {
                narwhal_pure_core_linetype_table_splice_v1(
                    empty_archive.as_ptr(),
                    empty_archive.len(),
                    table.as_ptr(),
                    table.len(),
                    std::ptr::null_mut(),
                    0,
                    &mut spliced_len,
                )
            },
            ERR_SHORT
        );
        let mut spliced = vec![0u8; spliced_len];
        assert_eq!(
            unsafe {
                narwhal_pure_core_linetype_table_splice_v1(
                    empty_archive.as_ptr(),
                    empty_archive.len(),
                    table.as_ptr(),
                    table.len(),
                    spliced.as_mut_ptr(),
                    spliced.len(),
                    &mut spliced_len,
                )
            },
            OK
        );
        assert_eq!(spliced, archive);
    }
}
