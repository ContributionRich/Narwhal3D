// SPDX-License-Identifier: GPL-3.0-or-later

//! The custom unit name and scale in a `.3dm` archive's own unit fields (#484).
//!
//! MEASURED (openNURBS 8 `ON_3dmSettings::Write`, `ON_3dmUnitsAndTolerances::Write`): the
//! settings table holds one `TCODE_SETTINGS_UNITSANDTOLS` record with a trailing CRC-32:
//! `i32 version (102), u32 unit system, f64 absolute/angle/relative tolerance, u32 display
//! mode, u32 display precision`, then (version 102) `f64 meters per unit` and the custom unit
//! name as a counted UTF-16 string. These are the fields `ON_UnitSystem` reads, so any
//! openNURBS application sees the same unit. rhino3dm can set only the unit system number, and
//! saves scale 1.0 with the name [`UNNAMED`]: `ON_UnitSystem::UnitSystemName` stands in for an
//! empty name.

use crate::preview::{
    chunk_header, end_mark_start, find_table, read_archive, replace_table, rewrite_atomically,
    table_records, Archive, Chunk, Window, TCODE_ENDOFTABLE,
};
use crate::zlib::crc32;

use std::fs::File;
use std::path::Path;

const TCODE_SETTINGS_TABLE: u32 = 0x1000_0015;
const TCODE_SETTINGS_UNITSANDTOLS: u32 = 0x2000_8031;
/// `ON::LengthUnitSystem::CustomUnits`.
const CUSTOM_UNITS: u32 = 11;
/// Bytes before `meters per unit`: version, unit system, three tolerances, two display fields.
const SCALE_AT: usize = 4 + 4 + 3 * 8 + 4 + 4;
const NAME_AT: usize = SCALE_AT + 8;
/// What openNURBS saves as the name of a custom unit that has none.
const UNNAMED: &str = "custom units";
/// OURS: the longest custom unit name accepted, in UTF-16 units (pure_core caps it lower).
const MAX_NAME_UNITS: usize = 4096;

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, PartialEq)]
pub struct CustomUnits {
    pub meters_per_unit: f64,
    pub name: String,
}

impl CustomUnits {
    /// What a writer that sets only the unit system number (rhino3dm) leaves behind.
    fn is_unset(&self) -> bool {
        self.name.is_empty() && self.meters_per_unit == 1.0
    }

    /// One ASCII line of JSON, safe for any console code page.
    pub fn to_json(&self) -> String {
        let mut name = String::new();
        for unit in self.name.encode_utf16() {
            match u8::try_from(unit) {
                Ok(byte @ 0x20..=0x7E) if byte != b'"' && byte != b'\\' => {
                    name.push(char::from(byte));
                }
                _ => name.push_str(&format!("\\u{unit:04x}")),
            }
        }
        format!(
            r#"{{"meters_per_unit": {:e}, "name": "{name}"}}"#,
            self.meters_per_unit
        )
    }
}

fn u32_at(data: &[u8], at: usize) -> Result<u32> {
    data.get(at..at + 4)
        .and_then(|bytes| bytes.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| "3dm units record is truncated".into())
}

/// Offset one past the counted UTF-16 name, and the name without its terminator.
fn name_in(data: &[u8]) -> Result<(usize, String)> {
    let count = u32_at(data, NAME_AT)? as usize;
    if count > MAX_NAME_UNITS {
        return Err("3dm custom unit name is too long".into());
    }
    let start = NAME_AT + 4;
    let end = start + 2 * count;
    let units: Vec<u16> = data
        .get(start..end)
        .ok_or("3dm custom unit name is truncated")?
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let text = units.strip_suffix(&[0]).unwrap_or(&units);
    String::from_utf16(text)
        .map(|name| (end, name))
        .map_err(|_| "3dm custom unit name is not UTF-16".into())
}

struct UnitsRecord {
    archive: Archive,
    table: Chunk,
    records: Vec<Chunk>,
    index: usize,
    /// Record content without its trailing CRC.
    data: Vec<u8>,
}

fn units_record(window: &mut Window<'_>) -> Result<UnitsRecord> {
    let archive = read_archive(window)?.ok_or("not a version 2+ 3dm archive")?;
    let table = find_table(window, archive, TCODE_SETTINGS_TABLE)?
        .ok_or("3dm archive has no settings table")?;
    let (records, terminated) = table_records(window, archive, table)?;
    if !terminated || records.last().map(|record| record.end) != Some(table.end) {
        return Err("3dm settings table does not end with its end-of-table record".into());
    }
    let mut found = records
        .iter()
        .enumerate()
        .filter(|(_, record)| record.tcode == TCODE_SETTINGS_UNITSANDTOLS);
    let (index, record) = found.next().ok_or("3dm archive has no units record")?;
    if found.next().is_some() {
        return Err("3dm archive has more than one units record".into());
    }
    let mut data = window.bytes(record.start, record.end - record.start)?;
    data.drain(..(record.data - record.start) as usize);
    let content = data
        .len()
        .checked_sub(4)
        .ok_or("3dm units record is truncated")?;
    if u32_at(&data, content)? != crc32(&data[..content]) {
        return Err("3dm units record checksum does not match".into());
    }
    data.truncate(content);
    Ok(UnitsRecord {
        archive,
        table,
        records,
        index,
        data,
    })
}

/// The custom unit the archive declares, or `None` when it is not in custom units or its
/// record predates the custom fields (versions 100 and 101).
fn declared(data: &[u8]) -> Result<Option<CustomUnits>> {
    let version = u32_at(data, 0)?;
    if !(102..200).contains(&version) || u32_at(data, 4)? != CUSTOM_UNITS {
        return Ok(None);
    }
    let scale = data
        .get(SCALE_AT..NAME_AT)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or("3dm units record is truncated")?;
    let name = name_in(data)?.1;
    Ok(Some(CustomUnits {
        meters_per_unit: f64::from_le_bytes(scale),
        name: if name == UNNAMED { String::new() } else { name },
    }))
}

/// The unit to adopt when opening `path`, or `None` to keep the document's own metadata.
///
/// The file's unit fields win: another application may have edited them since Narwhal saved.
/// Files Narwhal saved before it wrote these fields hold the writer's defaults, so with
/// `has_metadata` those defaults do not replace the stored unit.
pub fn read_custom_units(path: &Path, has_metadata: bool) -> Result<Option<CustomUnits>> {
    let mut file = File::open(path).map_err(|error| format!("open {}: {error}", path.display()))?;
    let length = file
        .metadata()
        .map_err(|error| format!("inspect {}: {error}", path.display()))?
        .len();
    let mut window = Window {
        file: &mut file,
        base: 0,
        length,
    };
    let units = declared(&units_record(&mut window)?.data)?;
    Ok(units.filter(|units| {
        units.meters_per_unit.is_finite()
            && units.meters_per_unit > 0.0
            && !(has_metadata && units.is_unset())
    }))
}

/// Store `units` in the unit fields of the 3dm archive at `path`, which must already be in
/// custom units. The file is replaced atomically and only the units record changes.
pub fn write_custom_units(path: &Path, units: &CustomUnits) -> Result<()> {
    if !units.meters_per_unit.is_finite() || units.meters_per_unit <= 0.0 {
        return Err("custom unit scale must be positive and finite".into());
    }
    let name = Some(units.name.trim()).filter(|name| !name.is_empty());
    let mut name: Vec<u16> = name.unwrap_or(UNNAMED).encode_utf16().collect();
    if name.contains(&0) || name.len() >= MAX_NAME_UNITS {
        return Err("custom unit name is not storable".into());
    }
    name.push(0);
    rewrite_atomically(path, |file, length, output| {
        rewrite_units(file, length, units.meters_per_unit, &name, output)
    })
}

fn rewrite_units(
    file: &mut File,
    length: u64,
    meters_per_unit: f64,
    name: &[u16],
    output: &mut File,
) -> Result<u64> {
    let mut window = Window {
        file,
        base: 0,
        length,
    };
    let found = units_record(&mut window)?;
    if declared(&found.data)?.is_none() {
        return Err("3dm archive is not in custom units".into());
    }
    let eof_start = end_mark_start(&mut window, found.archive, found.table)?;

    let (name_end, _) = name_in(&found.data)?;
    let mut data = found.data[..SCALE_AT].to_vec();
    data.extend_from_slice(&meters_per_unit.to_le_bytes());
    data.extend_from_slice(&(name.len() as u32).to_le_bytes());
    for unit in name {
        data.extend_from_slice(&unit.to_le_bytes());
    }
    data.extend_from_slice(&found.data[name_end..]); // fields a newer writer added
    let checksum = crc32(&data);

    let mut content = Vec::new();
    for (index, record) in found.records.iter().enumerate() {
        if index == found.index {
            content.extend_from_slice(&chunk_header(
                TCODE_SETTINGS_UNITSANDTOLS,
                data.len() as u64 + 4,
                found.archive,
            ));
            content.extend_from_slice(&data);
            content.extend_from_slice(&checksum.to_le_bytes());
        } else {
            content.extend_from_slice(&window.bytes(record.start, record.end - record.start)?);
        }
    }
    debug_assert!(found
        .records
        .last()
        .is_some_and(|record| record.tcode == TCODE_ENDOFTABLE));
    replace_table(
        &mut window,
        found.archive,
        found.table,
        eof_start,
        &content,
        output,
    )
}
