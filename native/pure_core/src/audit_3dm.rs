//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure, read-only openNURBS `.3dm` binary archive auditor (#965).
//!
//! Inspects an openNURBS `.3dm` byte stream without opening or mutating any
//! document: parses the 32-byte header (supporting 4-byte chunk lengths for
//! archive versions 2..50 and 8-byte chunk lengths for versions >= 50),
//! extracts model units from `TCODE_SETTINGS_UNITSANDTOLS`, inventories every
//! top-level table and its record count, classifies objects in
//! `TCODE_OBJECT_TABLE` by `ON::object_type` (with class-UUID fallback), and
//! records every chunk read/framing/CRC failure with its exact byte offset and
//! typecode without panicking.

use crate::nurbs_record::crc32;
use std::fmt::Write as _;

/// OURS: Conservative admission bounds for `.3dm` audit inputs.
pub const MAX_ARCHIVE_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_TOP_LEVEL_CHUNKS: usize = 4_096;
pub const MAX_TABLE_RECORDS: usize = 1_048_576;
pub const MAX_INNER_CHUNKS: usize = 1_024;
pub const MAX_ERRORS: usize = 4_096;
const MAX_NAME_CHARS: usize = 4_096;

const ARCHIVE_HEADER_LEN: usize = 32;
const SIGNATURE: &[u8; 24] = b"3D Geometry File Format ";

const TCODE_SHORT: u32 = 0x8000_0000;
const TCODE_CRC: u32 = 0x0000_8000;
const TCODE_TABLE: u32 = 0x1000_0000;
const TCODE_TABLEREC: u32 = 0x2000_0000;
const TCODE_INTERFACE: u32 = 0x0200_0000;
const TCODE_OPENNURBS_OBJECT: u32 = 0x0002_0000;

pub const TCODE_COMMENTBLOCK: u32 = 0x0000_0001;
pub const TCODE_SUMMARY: u32 = TCODE_INTERFACE | 0x0013;
pub const TCODE_ENDOFFILE: u32 = 0x0000_7FFF;
pub const TCODE_ENDOFTABLE: u32 = 0xFFFF_FFFF;

pub const TCODE_MATERIAL_TABLE: u32 = TCODE_TABLE | 0x0010;
pub const TCODE_LAYER_TABLE: u32 = TCODE_TABLE | 0x0011;
pub const TCODE_LIGHT_TABLE: u32 = TCODE_TABLE | 0x0012;
pub const TCODE_OBJECT_TABLE: u32 = TCODE_TABLE | 0x0013;
pub const TCODE_PROPERTIES_TABLE: u32 = TCODE_TABLE | 0x0014;
pub const TCODE_SETTINGS_TABLE: u32 = TCODE_TABLE | 0x0015;
pub const TCODE_BITMAP_TABLE: u32 = TCODE_TABLE | 0x0016;
pub const TCODE_USER_TABLE: u32 = TCODE_TABLE | 0x0017;
pub const TCODE_GROUP_TABLE: u32 = TCODE_TABLE | 0x0018;
pub const TCODE_FONT_TABLE: u32 = TCODE_TABLE | 0x0019;
pub const TCODE_DIMSTYLE_TABLE: u32 = TCODE_TABLE | 0x0020;
pub const TCODE_INSTANCE_DEFINITION_TABLE: u32 = TCODE_TABLE | 0x0021;
pub const TCODE_HATCHPATTERN_TABLE: u32 = TCODE_TABLE | 0x0022;
pub const TCODE_LINETYPE_TABLE: u32 = TCODE_TABLE | 0x0023;
pub const TCODE_OBSOLETE_LAYERSET_TABLE: u32 = TCODE_TABLE | 0x0024;
pub const TCODE_TEXTURE_MAPPING_TABLE: u32 = TCODE_TABLE | 0x0025;
pub const TCODE_HISTORYRECORD_TABLE: u32 = TCODE_TABLE | 0x0026;

pub const TCODE_PROPERTIES_REVISIONHISTORY: u32 = TCODE_TABLEREC | TCODE_CRC | 0x0021;
pub const TCODE_PROPERTIES_NOTES: u32 = TCODE_TABLEREC | TCODE_CRC | 0x0022;
pub const TCODE_PROPERTIES_PREVIEWIMAGE: u32 = TCODE_TABLEREC | TCODE_CRC | 0x0023;
pub const TCODE_PROPERTIES_APPLICATION: u32 = TCODE_TABLEREC | TCODE_CRC | 0x0024;
pub const TCODE_PROPERTIES_COMPRESSED_PREVIEWIMAGE: u32 = TCODE_TABLEREC | TCODE_CRC | 0x0025;
pub const TCODE_PROPERTIES_OPENNURBS_VERSION: u32 = TCODE_TABLEREC | TCODE_SHORT | 0x0026;

pub const TCODE_SETTINGS_UNITSANDTOLS: u32 = TCODE_TABLEREC | TCODE_CRC | 0x0031;

pub const TCODE_USER_TABLE_UUID: u32 = TCODE_TABLEREC | TCODE_CRC | 0x0080;
pub const TCODE_USER_TABLE_RECORD_HEADER: u32 = TCODE_TABLEREC | TCODE_CRC | 0x0082;
pub const TCODE_USER_RECORD: u32 = TCODE_TABLEREC | 0x0081;

pub const TCODE_OBJECT_RECORD: u32 = TCODE_TABLEREC | TCODE_CRC | 0x0070;
pub const TCODE_OBJECT_RECORD_TYPE: u32 = TCODE_INTERFACE | TCODE_SHORT | 0x0071;
pub const TCODE_OBJECT_RECORD_ATTRIBUTES: u32 = TCODE_INTERFACE | TCODE_CRC | 0x0072;
pub const TCODE_OBJECT_RECORD_END: u32 = TCODE_INTERFACE | TCODE_SHORT | 0x007F;

pub const TCODE_OPENNURBS_CLASS: u32 = TCODE_OPENNURBS_OBJECT | 0x7FFA;
pub const TCODE_OPENNURBS_CLASS_UUID: u32 = TCODE_OPENNURBS_OBJECT | TCODE_CRC | 0x7FFB;
pub const TCODE_OPENNURBS_CLASS_DATA: u32 = TCODE_OPENNURBS_OBJECT | TCODE_CRC | 0x7FFC;
pub const TCODE_OPENNURBS_CLASS_USERDATA: u32 = TCODE_OPENNURBS_OBJECT | 0x7FFD;
pub const TCODE_OPENNURBS_CLASS_END: u32 = TCODE_OPENNURBS_OBJECT | TCODE_SHORT | 0x7FFF;

const UNITS_SCALE_AT: usize = 4 + 4 + 3 * 8 + 4 + 4;
const UNITS_NAME_AT: usize = UNITS_SCALE_AT + 8;

/// `ON::LengthUnitSystem` values in `.3dm` settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelUnitSystem {
    None,
    Microns,
    Millimeters,
    Centimeters,
    Meters,
    Kilometers,
    Microinches,
    Mils,
    Inches,
    Feet,
    Miles,
    CustomUnits,
    Angstroms,
    Nanometers,
    Decimeters,
    Dekameters,
    Hectometers,
    Megameters,
    Gigameters,
    Yards,
    PrinterPoints,
    PrinterPicas,
    NauticalMiles,
    AstronomicalUnits,
    LightYears,
    Parsecs,
    Unset,
    Unknown(u32),
}

impl ModelUnitSystem {
    /// Decode raw `ON::LengthUnitSystem` integer value.
    pub fn from_raw(raw: u32) -> Self {
        match raw {
            0 => Self::None,
            1 => Self::Microns,
            2 => Self::Millimeters,
            3 => Self::Centimeters,
            4 => Self::Meters,
            5 => Self::Kilometers,
            6 => Self::Microinches,
            7 => Self::Mils,
            8 => Self::Inches,
            9 => Self::Feet,
            10 => Self::Miles,
            11 => Self::CustomUnits,
            12 => Self::Angstroms,
            13 => Self::Nanometers,
            14 => Self::Decimeters,
            15 => Self::Dekameters,
            16 => Self::Hectometers,
            17 => Self::Megameters,
            18 => Self::Gigameters,
            19 => Self::Yards,
            20 => Self::PrinterPoints,
            21 => Self::PrinterPicas,
            22 => Self::NauticalMiles,
            23 => Self::AstronomicalUnits,
            24 => Self::LightYears,
            25 => Self::Parsecs,
            255 => Self::Unset,
            other => Self::Unknown(other),
        }
    }

    /// Canonical unit system label.
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Microns => "Microns",
            Self::Millimeters => "Millimeters",
            Self::Centimeters => "Centimeters",
            Self::Meters => "Meters",
            Self::Kilometers => "Kilometers",
            Self::Microinches => "Microinches",
            Self::Mils => "Mils",
            Self::Inches => "Inches",
            Self::Feet => "Feet",
            Self::Miles => "Miles",
            Self::CustomUnits => "CustomUnits",
            Self::Angstroms => "Angstroms",
            Self::Nanometers => "Nanometers",
            Self::Decimeters => "Decimeters",
            Self::Dekameters => "Dekameters",
            Self::Hectometers => "Hectometers",
            Self::Megameters => "Megameters",
            Self::Gigameters => "Gigameters",
            Self::Yards => "Yards",
            Self::PrinterPoints => "PrinterPoints",
            Self::PrinterPicas => "PrinterPicas",
            Self::NauticalMiles => "NauticalMiles",
            Self::AstronomicalUnits => "AstronomicalUnits",
            Self::LightYears => "LightYears",
            Self::Parsecs => "Parsecs",
            Self::Unset => "Unset",
            Self::Unknown(_) => "Unknown",
        }
    }
}

/// Extracted model unit and tolerance fields from `TCODE_SETTINGS_UNITSANDTOLS`.
#[derive(Clone, Debug, PartialEq)]
pub struct UnitsReport {
    pub unit_system: ModelUnitSystem,
    pub custom_name: Option<String>,
    pub custom_meters_per_unit: Option<f64>,
    pub absolute_tolerance: Option<f64>,
    pub angle_tolerance_radians: Option<f64>,
    pub relative_tolerance: Option<f64>,
}

/// Known `.3dm` top-level table kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TableKind {
    Properties,
    Settings,
    Bitmap,
    TextureMapping,
    Material,
    Linetype,
    Layer,
    Group,
    Font,
    DimStyle,
    Light,
    HatchPattern,
    InstanceDefinition,
    Object,
    HistoryRecord,
    User,
    ObsoleteLayerSet,
    Unknown(u32),
}

impl TableKind {
    /// Identify a table kind from a top-level `TCODE_TABLE | ...` chunk typecode.
    pub fn from_tcode(tcode: u32) -> Option<Self> {
        if (tcode & 0xF000_0000) != TCODE_TABLE {
            return None;
        }
        Some(match tcode {
            TCODE_PROPERTIES_TABLE => Self::Properties,
            TCODE_SETTINGS_TABLE => Self::Settings,
            TCODE_BITMAP_TABLE => Self::Bitmap,
            TCODE_TEXTURE_MAPPING_TABLE => Self::TextureMapping,
            TCODE_MATERIAL_TABLE => Self::Material,
            TCODE_LINETYPE_TABLE => Self::Linetype,
            TCODE_LAYER_TABLE => Self::Layer,
            TCODE_GROUP_TABLE => Self::Group,
            TCODE_FONT_TABLE => Self::Font,
            TCODE_DIMSTYLE_TABLE => Self::DimStyle,
            TCODE_LIGHT_TABLE => Self::Light,
            TCODE_HATCHPATTERN_TABLE => Self::HatchPattern,
            TCODE_INSTANCE_DEFINITION_TABLE => Self::InstanceDefinition,
            TCODE_OBJECT_TABLE => Self::Object,
            TCODE_HISTORYRECORD_TABLE => Self::HistoryRecord,
            TCODE_USER_TABLE => Self::User,
            TCODE_OBSOLETE_LAYERSET_TABLE => Self::ObsoleteLayerSet,
            other => Self::Unknown(other),
        })
    }

    /// Human-readable table name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Properties => "Properties",
            Self::Settings => "Settings",
            Self::Bitmap => "Bitmap",
            Self::TextureMapping => "TextureMapping",
            Self::Material => "Material",
            Self::Linetype => "Linetype",
            Self::Layer => "Layer",
            Self::Group => "Group",
            Self::Font => "Font",
            Self::DimStyle => "DimStyle",
            Self::Light => "Light",
            Self::HatchPattern => "HatchPattern",
            Self::InstanceDefinition => "InstanceDefinition",
            Self::Object => "Object",
            Self::HistoryRecord => "HistoryRecord",
            Self::User => "User",
            Self::ObsoleteLayerSet => "ObsoleteLayerSet",
            Self::Unknown(_) => "Unknown",
        }
    }
}

/// Summary of one table chunk present in the `.3dm` archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableSummary {
    pub kind: TableKind,
    pub tcode: u32,
    pub offset: usize,
    pub byte_len: usize,
    pub record_count: usize,
    pub has_end_marker: bool,
}

/// Classified object categories counted from `TCODE_OBJECT_TABLE`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ObjectTypeCounts {
    pub point: usize,
    pub curve: usize,
    pub surface: usize,
    pub brep: usize,
    pub mesh: usize,
    pub extrusion: usize,
    pub annotation: usize,
    pub instance_ref: usize,
    pub other: usize,
}

impl ObjectTypeCounts {
    /// Total classified objects across all categories.
    pub fn total(self) -> usize {
        self.point
            .saturating_add(self.curve)
            .saturating_add(self.surface)
            .saturating_add(self.brep)
            .saturating_add(self.mesh)
            .saturating_add(self.extrusion)
            .saturating_add(self.annotation)
            .saturating_add(self.instance_ref)
            .saturating_add(self.other)
    }

    fn increment(&mut self, category: ObjectCategory) {
        match category {
            ObjectCategory::Point => self.point = self.point.saturating_add(1),
            ObjectCategory::Curve => self.curve = self.curve.saturating_add(1),
            ObjectCategory::Surface => self.surface = self.surface.saturating_add(1),
            ObjectCategory::Brep => self.brep = self.brep.saturating_add(1),
            ObjectCategory::Mesh => self.mesh = self.mesh.saturating_add(1),
            ObjectCategory::Extrusion => self.extrusion = self.extrusion.saturating_add(1),
            ObjectCategory::Annotation => self.annotation = self.annotation.saturating_add(1),
            ObjectCategory::InstanceRef => self.instance_ref = self.instance_ref.saturating_add(1),
            ObjectCategory::Other => self.other = self.other.saturating_add(1),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ObjectCategory {
    Point,
    Curve,
    Surface,
    Brep,
    Mesh,
    Extrusion,
    Annotation,
    InstanceRef,
    Other,
}

/// Classification of chunk/archive read errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditErrorKind {
    EmptyInput,
    InvalidSignature,
    InvalidVersion,
    UnsupportedVersion,
    TruncatedChunk,
    InvalidChunkLength,
    ChunkOutOfBounds,
    BadCrc,
    MalformedPayload,
    MissingEndOfTable,
    TrailingTableData,
    MissingEndOfFile,
    EndOfFileLengthMismatch,
    LimitExceeded,
}

/// A read/framing/CRC failure recorded with its exact archive byte offset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditError {
    pub offset: usize,
    pub typecode: Option<u32>,
    pub kind: AuditErrorKind,
    pub message: String,
}

/// Configurable audit options.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuditOptions {
    pub verify_crc: bool,
    pub include_empty_tables: bool,
    pub include_object_breakdown: bool,
}

impl Default for AuditOptions {
    fn default() -> Self {
        Self {
            verify_crc: true,
            include_empty_tables: true,
            include_object_breakdown: true,
        }
    }
}

/// Complete read-only audit report for a `.3dm` byte stream.
#[derive(Clone, Debug, PartialEq)]
pub struct Audit3dmReport {
    pub archive_version: Option<u32>,
    pub opennurbs_version: Option<u32>,
    pub file_size: usize,
    pub length_size: Option<usize>,
    pub units: Option<UnitsReport>,
    pub tables: Vec<TableSummary>,
    pub objects: ObjectTypeCounts,
    pub errors: Vec<AuditError>,
    pub omitted_errors: usize,
    pub unverified_crc_count: usize,
}

impl Audit3dmReport {
    /// Total records across all tables matching `kind`.
    pub fn table_count(&self, kind: TableKind) -> usize {
        self.tables
            .iter()
            .filter(|table| table.kind == kind)
            .map(|table| table.record_count)
            .sum()
    }

    /// True if any read, framing, or CRC error was encountered.
    pub fn has_errors(&self) -> bool {
        !self.errors.is_empty()
    }

    /// Format a deterministic, human-readable audit report.
    pub fn format_summary(&self, options: AuditOptions) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "Audit3dmFile Report ({} bytes)", self.file_size);
        match self.archive_version {
            Some(ver) => {
                let _ = write!(out, "Version: {ver}");
                if let Some(on_ver) = self.opennurbs_version {
                    let _ = write!(out, " (openNURBS {on_ver})");
                }
                let _ = writeln!(out);
            }
            None => {
                let _ = writeln!(out, "Version: unknown");
            }
        }
        match &self.units {
            Some(units) => {
                let _ = write!(out, "Units: {}", units.unit_system.name());
                if units.unit_system == ModelUnitSystem::CustomUnits {
                    if let Some(name) = &units.custom_name {
                        let _ = write!(out, " ({name})");
                    }
                    if let Some(scale) = units.custom_meters_per_unit {
                        let _ = write!(out, " [{scale:e} m/unit]");
                    }
                }
                let _ = writeln!(out);
            }
            None => {
                let _ = writeln!(out, "Units: unknown");
            }
        }

        let _ = writeln!(out, "Tables ({}):", self.tables.len());
        for table in &self.tables {
            if !options.include_empty_tables && table.record_count == 0 {
                continue;
            }
            let _ = writeln!(
                out,
                "  - {}: {} record(s) (offset {}, {} bytes)",
                table.kind.name(),
                table.record_count,
                table.offset,
                table.byte_len
            );
        }

        let _ = writeln!(out, "Objects (total {}):", self.objects.total());
        if options.include_object_breakdown {
            let _ = writeln!(out, "  - Point: {}", self.objects.point);
            let _ = writeln!(out, "  - Curve: {}", self.objects.curve);
            let _ = writeln!(out, "  - Surface: {}", self.objects.surface);
            let _ = writeln!(out, "  - Brep: {}", self.objects.brep);
            let _ = writeln!(out, "  - Mesh: {}", self.objects.mesh);
            let _ = writeln!(out, "  - Extrusion: {}", self.objects.extrusion);
            let _ = writeln!(out, "  - Annotation: {}", self.objects.annotation);
            let _ = writeln!(out, "  - InstanceRef: {}", self.objects.instance_ref);
            let _ = writeln!(out, "  - Other: {}", self.objects.other);
        }

        if self.errors.is_empty() {
            let _ = writeln!(out, "Errors: 0");
        } else {
            let total_errors = self.errors.len().saturating_add(self.omitted_errors);
            let _ = writeln!(out, "Errors ({total_errors}):");
            for err in &self.errors {
                match err.typecode {
                    Some(tcode) => {
                        let _ = writeln!(
                            out,
                            "  - offset {} (0x{tcode:08X}): {}",
                            err.offset, err.message
                        );
                    }
                    None => {
                        let _ = writeln!(out, "  - offset {}: {}", err.offset, err.message);
                    }
                }
            }
            if self.omitted_errors > 0 {
                let _ = writeln!(
                    out,
                    "  ... ({} additional error(s) omitted; cap {MAX_ERRORS})",
                    self.omitted_errors
                );
            }
        }
        if self.unverified_crc_count > 0 {
            let _ = writeln!(
                out,
                "Unverified container/mixed CRCs: {}",
                self.unverified_crc_count
            );
        }
        out
    }

    fn push_error(
        &mut self,
        offset: usize,
        typecode: Option<u32>,
        kind: AuditErrorKind,
        message: String,
    ) {
        if self.errors.len() < MAX_ERRORS {
            self.errors.push(AuditError {
                offset,
                typecode,
                kind,
                message,
            });
        } else {
            self.omitted_errors = self.omitted_errors.saturating_add(1);
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Chunk {
    tcode: u32,
    start: usize,
    data: usize,
    end: usize,
    is_long: bool,
    short_value: i64,
}

enum ChunkReadError {
    TruncatedHeader {
        offset: usize,
        typecode: Option<u32>,
    },
    NegativeLength {
        offset: usize,
        typecode: u32,
        value: i64,
    },
    Overflow {
        offset: usize,
        typecode: u32,
    },
    ExceedsLimit {
        offset: usize,
        typecode: u32,
        data: usize,
        declared_end: usize,
        limit: usize,
    },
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

fn read_u64_le(bytes: &[u8], offset: usize) -> Option<u64> {
    let end = offset.checked_add(8)?;
    let slice = bytes.get(offset..end)?;
    let arr: [u8; 8] = slice.try_into().ok()?;
    Some(u64::from_le_bytes(arr))
}

fn read_i64_le(bytes: &[u8], offset: usize) -> Option<i64> {
    let end = offset.checked_add(8)?;
    let slice = bytes.get(offset..end)?;
    let arr: [u8; 8] = slice.try_into().ok()?;
    Some(i64::from_le_bytes(arr))
}

fn read_f64_le(bytes: &[u8], offset: usize) -> Option<f64> {
    let end = offset.checked_add(8)?;
    let slice = bytes.get(offset..end)?;
    let arr: [u8; 8] = slice.try_into().ok()?;
    Some(f64::from_le_bytes(arr))
}

fn read_chunk(
    bytes: &[u8],
    length_size: usize,
    start: usize,
    limit: usize,
) -> Result<Chunk, ChunkReadError> {
    let Some(tcode_end) = start.checked_add(4) else {
        return Err(ChunkReadError::TruncatedHeader {
            offset: start,
            typecode: None,
        });
    };
    if tcode_end > limit || tcode_end > bytes.len() {
        return Err(ChunkReadError::TruncatedHeader {
            offset: start,
            typecode: None,
        });
    }
    let Some(tcode) = read_u32_le(bytes, start) else {
        return Err(ChunkReadError::TruncatedHeader {
            offset: start,
            typecode: None,
        });
    };
    let Some(data) = tcode_end.checked_add(length_size) else {
        return Err(ChunkReadError::Overflow {
            offset: start,
            typecode: tcode,
        });
    };
    if data > limit || data > bytes.len() {
        return Err(ChunkReadError::TruncatedHeader {
            offset: start,
            typecode: Some(tcode),
        });
    }
    let value: i64 = if length_size == 8 {
        read_i64_le(bytes, tcode_end).ok_or(ChunkReadError::TruncatedHeader {
            offset: start,
            typecode: Some(tcode),
        })?
    } else {
        let raw = read_u32_le(bytes, tcode_end).ok_or(ChunkReadError::TruncatedHeader {
            offset: start,
            typecode: Some(tcode),
        })?;
        if (tcode & TCODE_SHORT) != 0 {
            i64::from(raw as i32)
        } else {
            i64::from(raw)
        }
    };
    if (tcode & TCODE_SHORT) != 0 {
        return Ok(Chunk {
            tcode,
            start,
            data,
            end: data,
            is_long: false,
            short_value: value,
        });
    }
    if value < 0 {
        return Err(ChunkReadError::NegativeLength {
            offset: start,
            typecode: tcode,
            value,
        });
    }
    let Ok(len) = usize::try_from(value) else {
        return Err(ChunkReadError::Overflow {
            offset: start,
            typecode: tcode,
        });
    };
    let Some(end) = data.checked_add(len) else {
        return Err(ChunkReadError::Overflow {
            offset: start,
            typecode: tcode,
        });
    };
    if end > limit || end > bytes.len() {
        return Err(ChunkReadError::ExceedsLimit {
            offset: start,
            typecode: tcode,
            data,
            declared_end: end,
            limit: limit.min(bytes.len()),
        });
    }
    Ok(Chunk {
        tcode,
        start,
        data,
        end,
        is_long: true,
        short_value: value,
    })
}

fn record_chunk_read_error(report: &mut Audit3dmReport, err: ChunkReadError, context: &str) {
    match err {
        ChunkReadError::TruncatedHeader { offset, typecode } => {
            report.push_error(
                offset,
                typecode,
                AuditErrorKind::TruncatedChunk,
                format!("truncated chunk header in {context}"),
            );
        }
        ChunkReadError::NegativeLength {
            offset,
            typecode,
            value,
        } => {
            report.push_error(
                offset,
                Some(typecode),
                AuditErrorKind::InvalidChunkLength,
                format!("negative chunk length {value} in {context}"),
            );
        }
        ChunkReadError::Overflow { offset, typecode } => {
            report.push_error(
                offset,
                Some(typecode),
                AuditErrorKind::InvalidChunkLength,
                format!("chunk length overflows address space in {context}"),
            );
        }
        ChunkReadError::ExceedsLimit {
            offset,
            typecode,
            declared_end,
            limit,
            ..
        } => {
            let kind = if limit == report.file_size {
                AuditErrorKind::TruncatedChunk
            } else {
                AuditErrorKind::ChunkOutOfBounds
            };
            report.push_error(
                offset,
                Some(typecode),
                kind,
                format!("chunk end {declared_end} exceeds {context} boundary {limit}"),
            );
        }
    }
}

fn verify_chunk_crc(bytes: &[u8], chunk: Chunk, report: &mut Audit3dmReport) -> bool {
    let Some(payload) = bytes.get(chunk.data..chunk.end) else {
        report.push_error(
            chunk.start,
            Some(chunk.tcode),
            AuditErrorKind::ChunkOutOfBounds,
            "chunk payload out of bounds".to_owned(),
        );
        return false;
    };
    let Some(body_len) = payload.len().checked_sub(4) else {
        report.push_error(
            chunk.start,
            Some(chunk.tcode),
            AuditErrorKind::MalformedPayload,
            "CRC-protected chunk shorter than 4 bytes".to_owned(),
        );
        return false;
    };
    let (data, crc_bytes) = payload.split_at(body_len);
    verify_stored_crc(data, crc_bytes, chunk, report)
}

/// The user table's UUID record: openNURBS writes a header chunk with a checksum of its own
/// after the UUID, and a record's checksum covers only the bytes that are in no inner chunk.
fn verify_user_table_uuid_crc(
    bytes: &[u8],
    length_size: usize,
    chunk: Chunk,
    report: &mut Audit3dmReport,
) {
    let inner = chunk.data.saturating_add(16);
    let crc_at = chunk.end.saturating_sub(4);
    if inner >= crc_at || read_u32_le(bytes, inner) != Some(TCODE_USER_TABLE_RECORD_HEADER) {
        let _ = verify_chunk_crc(bytes, chunk, report);
        return;
    }
    match read_chunk(bytes, length_size, inner, crc_at) {
        Ok(header) => {
            let _ = verify_chunk_crc(bytes, header, report);
            let direct = bytes
                .get(chunk.data..inner)
                .zip(bytes.get(header.end..crc_at));
            if let (Some((uuid, rest)), Some(stored)) = (direct, bytes.get(crc_at..chunk.end)) {
                let _ = verify_stored_crc(&[uuid, rest].concat(), stored, chunk, report);
            }
        }
        Err(err) => record_chunk_read_error(report, err, "user table header"),
    }
}

fn verify_stored_crc(
    data: &[u8],
    crc_bytes: &[u8],
    chunk: Chunk,
    report: &mut Audit3dmReport,
) -> bool {
    let Ok(arr): Result<[u8; 4], _> = crc_bytes.try_into() else {
        return false;
    };
    let stored = u32::from_le_bytes(arr);
    let computed = crc32(data);
    if stored != computed {
        report.push_error(
            chunk.start,
            Some(chunk.tcode),
            AuditErrorKind::BadCrc,
            format!("CRC mismatch: stored 0x{stored:08X}, computed 0x{computed:08X}"),
        );
        return false;
    }
    true
}

fn verify_compressed_preview_crc(
    bytes: &[u8],
    length_size: usize,
    chunk: Chunk,
    verify_crc: bool,
    report: &mut Audit3dmReport,
) {
    let payload_len = chunk.end.saturating_sub(chunk.data);
    if payload_len < 40 + 4 {
        report.push_error(
            chunk.start,
            Some(chunk.tcode),
            AuditErrorKind::MalformedPayload,
            "compressed preview record shorter than BITMAPINFOHEADER + CRC".to_owned(),
        );
        return;
    }
    let crc_at = chunk.end - 4;
    let Some(header_bytes) = bytes.get(chunk.data..chunk.data + 40) else {
        return;
    };
    let bit_count = read_u32_le(header_bytes, 14).map(|v| v as u16).unwrap_or(0);
    let size_image = read_u32_le(header_bytes, 20).unwrap_or(0) as usize;
    let colors_used = read_u32_le(header_bytes, 32).unwrap_or(0) as usize;
    let palette_entries = if colors_used != 0 {
        colors_used
    } else {
        match bit_count {
            1 => 2,
            4 => 16,
            8 => 256,
            _ => 0,
        }
    };
    let palette_size = palette_entries.saturating_mul(4);

    let mut direct = header_bytes.to_vec();
    let mut pos = chunk.data + 40;
    let mut buffers_read = 0usize;
    let mut total_uncompressed = 0usize;
    while pos < crc_at && buffers_read < 2 {
        let Some(size_bytes) = bytes.get(pos..pos.saturating_add(4)) else {
            report.push_error(
                pos,
                Some(chunk.tcode),
                AuditErrorKind::MalformedPayload,
                "truncated compressed preview buffer header".to_owned(),
            );
            return;
        };
        if pos + 4 > crc_at {
            report.push_error(
                pos,
                Some(chunk.tcode),
                AuditErrorKind::MalformedPayload,
                "compressed preview buffer overruns chunk".to_owned(),
            );
            return;
        }
        direct.extend_from_slice(size_bytes);
        pos += 4;
        let buf_size =
            u32::from_le_bytes([size_bytes[0], size_bytes[1], size_bytes[2], size_bytes[3]])
                as usize;
        if buf_size > 0 {
            if pos + 5 > crc_at {
                report.push_error(
                    pos,
                    Some(chunk.tcode),
                    AuditErrorKind::MalformedPayload,
                    "truncated compressed preview buffer metadata".to_owned(),
                );
                return;
            }
            let Some(meta) = bytes.get(pos..pos + 5) else {
                return;
            };
            direct.extend_from_slice(meta);
            pos += 5;
            match meta[4] {
                0 => {
                    let Some(end) = pos.checked_add(buf_size) else {
                        return;
                    };
                    if end > crc_at {
                        report.push_error(
                            pos,
                            Some(chunk.tcode),
                            AuditErrorKind::MalformedPayload,
                            "uncompressed preview buffer overruns chunk".to_owned(),
                        );
                        return;
                    }
                    if let Some(raw) = bytes.get(pos..end) {
                        direct.extend_from_slice(raw);
                    }
                    pos = end;
                }
                1 => {
                    let nested = match read_chunk(bytes, length_size, pos, crc_at) {
                        Ok(c) => c,
                        Err(err) => {
                            record_chunk_read_error(report, err, "compressed preview");
                            return;
                        }
                    };
                    if verify_crc && !verify_chunk_crc(bytes, nested, report) {
                        return;
                    }
                    pos = nested.end;
                }
                method => {
                    report.push_error(
                        pos - 1,
                        Some(chunk.tcode),
                        AuditErrorKind::MalformedPayload,
                        format!("unknown preview compression method {method}"),
                    );
                    return;
                }
            }
        }
        buffers_read += 1;
        total_uncompressed = total_uncompressed.saturating_add(buf_size);
        if total_uncompressed >= palette_size.saturating_add(size_image) {
            break;
        }
    }

    if verify_crc && pos == crc_at {
        if let Some(stored) = read_u32_le(bytes, crc_at) {
            let computed = crc32(&direct);
            if stored != computed {
                report.push_error(
                    chunk.start,
                    Some(chunk.tcode),
                    AuditErrorKind::BadCrc,
                    format!("CRC mismatch: stored 0x{stored:08X}, computed 0x{computed:08X}"),
                );
            }
        }
    }
}

fn parse_units_payload(
    bytes: &[u8],
    chunk: Chunk,
    verify_crc: bool,
    report: &mut Audit3dmReport,
) -> Option<UnitsReport> {
    if verify_crc && !verify_chunk_crc(bytes, chunk, report) {
        return None;
    }
    let full = bytes.get(chunk.data..chunk.end)?;
    let Some(body_len) = full.len().checked_sub(4) else {
        report.push_error(
            chunk.start,
            Some(chunk.tcode),
            AuditErrorKind::MalformedPayload,
            "units record shorter than 4-byte CRC".to_owned(),
        );
        return None;
    };
    let data = full.get(..body_len)?;
    if data.len() < 40 {
        report.push_error(
            chunk.start,
            Some(chunk.tcode),
            AuditErrorKind::MalformedPayload,
            format!(
                "units record payload too short ({} bytes, expected >= 40)",
                data.len()
            ),
        );
        return None;
    }
    let version = read_i32_le(data, 0)?;
    if version >= 102 && data.len() < UNITS_NAME_AT + 4 {
        report.push_error(
            chunk.start,
            Some(chunk.tcode),
            AuditErrorKind::MalformedPayload,
            format!(
                "version {version} units record payload too short ({} bytes, expected >= {})",
                data.len(),
                UNITS_NAME_AT + 4
            ),
        );
        return None;
    }

    let raw_unit = read_u32_le(data, 4)?;
    let unit_system = ModelUnitSystem::from_raw(raw_unit);
    let absolute_tolerance = read_f64_le(data, 8);
    let angle_tolerance_radians = read_f64_le(data, 16);
    let relative_tolerance = read_f64_le(data, 24);

    let (custom_meters_per_unit, custom_name) = if version >= 102 {
        let scale = read_f64_le(data, UNITS_SCALE_AT).filter(|v| v.is_finite() && *v > 0.0);
        let Some(name_count_raw) = read_u32_le(data, UNITS_NAME_AT) else {
            report.push_error(
                chunk.start,
                Some(chunk.tcode),
                AuditErrorKind::MalformedPayload,
                "units record missing custom unit name length".to_owned(),
            );
            return None;
        };
        let count = usize::try_from(name_count_raw).ok()?;
        if count > MAX_NAME_CHARS {
            report.push_error(
                chunk.start,
                Some(chunk.tcode),
                AuditErrorKind::LimitExceeded,
                format!("units record custom name length {count} exceeds limit"),
            );
            return None;
        }
        let name_start = UNITS_NAME_AT.checked_add(4)?;
        let byte_len = count.checked_mul(2)?;
        let name_end = name_start.checked_add(byte_len)?;
        let Some(raw_name) = data.get(name_start..name_end) else {
            report.push_error(
                chunk.start,
                Some(chunk.tcode),
                AuditErrorKind::MalformedPayload,
                format!(
                    "units record custom name truncated (need {name_end} bytes, have {})",
                    data.len()
                ),
            );
            return None;
        };
        let name = if unit_system == ModelUnitSystem::CustomUnits {
            let mut units = Vec::with_capacity(count);
            for pair in raw_name.chunks_exact(2) {
                units.push(u16::from_le_bytes([pair[0], pair[1]]));
            }
            while units.last() == Some(&0) {
                units.pop();
            }
            String::from_utf16(&units)
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        (
            if unit_system == ModelUnitSystem::CustomUnits {
                scale
            } else {
                None
            },
            name,
        )
    } else {
        (None, None)
    };

    Some(UnitsReport {
        unit_system,
        custom_name,
        custom_meters_per_unit,
        absolute_tolerance,
        angle_tolerance_radians,
        relative_tolerance,
    })
}

fn classify_on_object_type(raw: i64) -> Option<ObjectCategory> {
    let code = u32::try_from(raw).ok()?;
    match code {
        0x0000_0001 | 0x0000_0002 => Some(ObjectCategory::Point),
        0x0000_0004 => Some(ObjectCategory::Curve),
        0x0000_0008 => Some(ObjectCategory::Surface),
        0x0000_0010 => Some(ObjectCategory::Brep),
        0x0000_0020 => Some(ObjectCategory::Mesh),
        0x0000_0200 | 0x0000_2000 => Some(ObjectCategory::Annotation),
        0x0000_1000 => Some(ObjectCategory::InstanceRef),
        0x4000_0000 => Some(ObjectCategory::Extrusion),
        _ => None,
    }
}

fn is_leaf_class_uuid(uuid: &[u8; 16]) -> bool {
    // Classes whose `TCODE_OPENNURBS_CLASS_DATA` contains only direct fields (no nested chunks).
    const LEAF_UUIDS: &[[u8; 16]] = &[
        // ON_Point
        [
            0x1d, 0x1a, 0x10, 0xc3, 0x57, 0xf1, 0xd3, 0x11, 0xbf, 0xe7, 0x00, 0x10, 0x83, 0x01,
            0x22, 0xf0,
        ],
        // ON_LineCurve
        [
            0xdb, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01,
            0x22, 0xf0,
        ],
        // ON_NurbsCurve
        [
            0xdd, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01,
            0x22, 0xf0,
        ],
        // ON_PolylineCurve
        [
            0xe6, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01,
            0x22, 0xf0,
        ],
        // ON_NurbsSurface
        [
            0xde, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01,
            0x22, 0xf0,
        ],
        // ON_PlaneSurface
        [
            0xdf, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01,
            0x22, 0xf0,
        ],
    ];
    LEAF_UUIDS.iter().any(|known| known == uuid)
}

fn classify_class_uuid(uuid: &[u8; 16]) -> Option<ObjectCategory> {
    // Standard openNURBS class UUIDs stored in little-endian Windows GUID layout.
    const POINT_UUID: [u8; 16] = [
        0x1d, 0x1a, 0x10, 0xc3, 0x57, 0xf1, 0xd3, 0x11, 0xbf, 0xe7, 0x00, 0x10, 0x83, 0x01, 0x22,
        0xf0,
    ];
    const LINE_CURVE_UUID: [u8; 16] = [
        0xdb, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22,
        0xf0,
    ];
    const NURBS_CURVE_UUID: [u8; 16] = [
        0xdd, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22,
        0xf0,
    ];
    const POLY_CURVE_UUID: [u8; 16] = [
        0xe0, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22,
        0xf0,
    ];
    const POLYLINE_CURVE_UUID: [u8; 16] = [
        0xe6, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22,
        0xf0,
    ];
    const NURBS_SURFACE_UUID: [u8; 16] = [
        0xde, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22,
        0xf0,
    ];
    const PLANE_SURFACE_UUID: [u8; 16] = [
        0xdf, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22,
        0xf0,
    ];
    const REV_SURFACE_UUID: [u8; 16] = [
        0xd3, 0x20, 0x62, 0xa1, 0x3b, 0x16, 0xd4, 0x11, 0x80, 0x00, 0x00, 0x10, 0x83, 0x01, 0x22,
        0xf0,
    ];
    if *uuid == POINT_UUID {
        Some(ObjectCategory::Point)
    } else if *uuid == LINE_CURVE_UUID
        || *uuid == NURBS_CURVE_UUID
        || *uuid == POLY_CURVE_UUID
        || *uuid == POLYLINE_CURVE_UUID
    {
        Some(ObjectCategory::Curve)
    } else if *uuid == NURBS_SURFACE_UUID
        || *uuid == PLANE_SURFACE_UUID
        || *uuid == REV_SURFACE_UUID
    {
        Some(ObjectCategory::Surface)
    } else {
        None
    }
}

fn scan_opennurbs_class(
    bytes: &[u8],
    length_size: usize,
    class_chunk: Chunk,
    options: AuditOptions,
    report: &mut Audit3dmReport,
) -> Option<ObjectCategory> {
    let mut pos = class_chunk.data;
    let mut uuid_category = None;
    let mut class_uuid: Option<[u8; 16]> = None;
    let mut saw_data = false;
    let mut saw_end = false;
    let mut hit_error = false;
    let mut hit_limit = false;

    for step in 0..=MAX_INNER_CHUNKS {
        if pos >= class_chunk.end {
            break;
        }
        let child = match read_chunk(bytes, length_size, pos, class_chunk.end) {
            Ok(c) => c,
            Err(err) => {
                record_chunk_read_error(report, err, "class chunk");
                hit_error = true;
                break;
            }
        };
        if step == MAX_INNER_CHUNKS && child.tcode != TCODE_OPENNURBS_CLASS_END {
            report.push_error(
                pos,
                Some(child.tcode),
                AuditErrorKind::LimitExceeded,
                "class chunk inner scan limit exceeded".to_owned(),
            );
            hit_limit = true;
            break;
        }
        match child.tcode {
            TCODE_OPENNURBS_CLASS_UUID => {
                if options.verify_crc {
                    let _ = verify_chunk_crc(bytes, child, report);
                }
                if let Some(uuid_slice) = bytes.get(child.data..child.data.saturating_add(16)) {
                    if child.end.saturating_sub(child.data) >= 16 {
                        if let Ok(uuid) = <[u8; 16]>::try_from(uuid_slice) {
                            class_uuid = Some(uuid);
                            uuid_category = classify_class_uuid(&uuid);
                        }
                    }
                }
            }
            TCODE_OPENNURBS_CLASS_DATA => {
                saw_data = true;
                if child.end.saturating_sub(child.data) < 4 {
                    report.push_error(
                        child.start,
                        Some(child.tcode),
                        AuditErrorKind::MalformedPayload,
                        "class data chunk shorter than 4-byte CRC trailer".to_owned(),
                    );
                } else if options.verify_crc {
                    if class_uuid.is_some_and(|id| is_leaf_class_uuid(&id)) {
                        let _ = verify_chunk_crc(bytes, child, report);
                    } else {
                        report.unverified_crc_count = report.unverified_crc_count.saturating_add(1);
                    }
                }
            }
            TCODE_OPENNURBS_CLASS_END => {
                saw_end = true;
                break;
            }
            _ => {}
        }
        if child.end <= pos {
            report.push_error(
                child.start,
                Some(child.tcode),
                AuditErrorKind::InvalidChunkLength,
                "non-advancing chunk inside class record".to_owned(),
            );
            hit_error = true;
            break;
        }
        pos = child.end;
    }

    let is_nil_object = class_uuid == Some([0u8; 16]) && !saw_data;
    if !saw_end && !hit_error && !hit_limit && !is_nil_object {
        report.push_error(
            class_chunk.end,
            Some(class_chunk.tcode),
            AuditErrorKind::MalformedPayload,
            "class chunk missing TCODE_OPENNURBS_CLASS_END marker".to_owned(),
        );
    }
    uuid_category
}

fn scan_object_record(
    bytes: &[u8],
    length_size: usize,
    record: Chunk,
    options: AuditOptions,
    report: &mut Audit3dmReport,
) -> ObjectCategory {
    let mut pos = record.data;
    let mut by_type = None;
    let mut by_uuid = None;
    let mut saw_end = false;
    let mut hit_error = false;
    let mut hit_limit = false;

    for step in 0..=MAX_INNER_CHUNKS {
        if pos >= record.end {
            break;
        }
        let child = match read_chunk(bytes, length_size, pos, record.end) {
            Ok(c) => c,
            Err(err) => {
                record_chunk_read_error(report, err, "object record");
                hit_error = true;
                break;
            }
        };
        if step == MAX_INNER_CHUNKS && child.tcode != TCODE_OBJECT_RECORD_END {
            report.push_error(
                pos,
                Some(child.tcode),
                AuditErrorKind::LimitExceeded,
                "object record inner scan limit exceeded".to_owned(),
            );
            hit_limit = true;
            break;
        }
        match child.tcode {
            TCODE_OBJECT_RECORD_TYPE => {
                by_type = classify_on_object_type(child.short_value);
            }
            TCODE_OPENNURBS_CLASS => {
                by_uuid = scan_opennurbs_class(bytes, length_size, child, options, report);
            }
            TCODE_OBJECT_RECORD_ATTRIBUTES => {
                if child.end.saturating_sub(child.data) < 4 {
                    report.push_error(
                        child.start,
                        Some(child.tcode),
                        AuditErrorKind::MalformedPayload,
                        "object attributes chunk shorter than 4-byte CRC trailer".to_owned(),
                    );
                } else if options.verify_crc {
                    // Attributes may embed child chunks (e.g. userdata) in v5+.
                    report.unverified_crc_count = report.unverified_crc_count.saturating_add(1);
                }
            }
            TCODE_OBJECT_RECORD_END => {
                saw_end = true;
                let rem = record.end.saturating_sub(child.end);
                if rem < 4 {
                    report.push_error(
                        child.end,
                        Some(record.tcode),
                        AuditErrorKind::MalformedPayload,
                        format!(
                            "object record missing 4-byte CRC trailer after TCODE_OBJECT_RECORD_END (remaining {rem} bytes)"
                        ),
                    );
                } else if rem > 4 {
                    report.push_error(
                        child.end,
                        Some(child.tcode),
                        AuditErrorKind::TrailingTableData,
                        format!("unexpected {rem} trailing bytes after TCODE_OBJECT_RECORD_END"),
                    );
                } else if options.verify_crc {
                    if let Some(crc_bytes) = bytes.get(child.end..record.end) {
                        if let Ok(arr) = <[u8; 4]>::try_from(crc_bytes) {
                            let stored = u32::from_le_bytes(arr);
                            // openNURBS computes container CRC over direct bytes only (0 bytes when all content is child chunks).
                            let computed = crc32(&[]);
                            if stored != computed {
                                report.push_error(
                                    record.start,
                                    Some(record.tcode),
                                    AuditErrorKind::BadCrc,
                                    format!(
                                        "object record CRC mismatch: stored 0x{stored:08X}, computed 0x{computed:08X}"
                                    ),
                                );
                            }
                        }
                    }
                }
                break;
            }
            _ => {}
        }
        if child.end <= pos {
            report.push_error(
                child.start,
                Some(child.tcode),
                AuditErrorKind::InvalidChunkLength,
                "non-advancing chunk inside object record".to_owned(),
            );
            hit_error = true;
            break;
        }
        pos = child.end;
    }
    if !saw_end && !hit_error && !hit_limit {
        report.push_error(
            record.end,
            Some(record.tcode),
            AuditErrorKind::MalformedPayload,
            "object record missing TCODE_OBJECT_RECORD_END marker".to_owned(),
        );
    }
    by_type.or(by_uuid).unwrap_or(ObjectCategory::Other)
}

#[derive(Clone, Copy)]
struct TableSpan {
    tcode: u32,
    start: usize,
    data: usize,
    limit: usize,
    declared_end: usize,
}

fn verify_container_record_trailer(
    bytes: &[u8],
    outer: Chunk,
    inner_end: usize,
    options: AuditOptions,
    report: &mut Audit3dmReport,
) {
    if (outer.tcode & TCODE_CRC) == 0 {
        return;
    }
    let rem = outer.end.saturating_sub(inner_end);
    if rem < 4 {
        report.push_error(
            inner_end,
            Some(outer.tcode),
            AuditErrorKind::MalformedPayload,
            format!("table record missing 4-byte CRC trailer (remaining {rem} bytes)"),
        );
    } else if rem > 4 {
        report.push_error(
            inner_end,
            Some(outer.tcode),
            AuditErrorKind::TrailingTableData,
            format!("unexpected {rem} trailing bytes in table record"),
        );
    } else if options.verify_crc {
        if let Some(crc_bytes) = bytes.get(inner_end..outer.end) {
            if let Ok(arr) = <[u8; 4]>::try_from(crc_bytes) {
                let stored = u32::from_le_bytes(arr);
                let computed = crc32(&[]);
                if stored != computed {
                    report.push_error(
                        outer.start,
                        Some(outer.tcode),
                        AuditErrorKind::BadCrc,
                        format!(
                            "table record CRC mismatch: stored 0x{stored:08X}, computed 0x{computed:08X}"
                        ),
                    );
                }
            }
        }
    }
}

fn scan_table(
    bytes: &[u8],
    length_size: usize,
    span: TableSpan,
    options: AuditOptions,
    report: &mut Audit3dmReport,
) {
    let TableSpan {
        tcode: table_tcode,
        start: table_start,
        data: table_data,
        limit: table_limit,
        declared_end: table_declared_end,
    } = span;
    let Some(kind) = TableKind::from_tcode(table_tcode) else {
        return;
    };
    let mut pos = table_data;
    let mut record_count = 0usize;
    let mut has_end_marker = false;
    let mut hit_error = false;
    let mut hit_limit = false;

    for step in 0..=MAX_TABLE_RECORDS {
        if pos >= table_limit {
            break;
        }
        let child = match read_chunk(bytes, length_size, pos, table_limit) {
            Ok(c) => c,
            Err(err) => {
                record_chunk_read_error(report, err, &format!("{} table", kind.name()));
                hit_error = true;
                break;
            }
        };
        if child.tcode == TCODE_ENDOFTABLE {
            has_end_marker = true;
            if child.end < table_limit {
                report.push_error(
                    child.end,
                    Some(child.tcode),
                    AuditErrorKind::TrailingTableData,
                    format!(
                        "unexpected {} trailing bytes after TCODE_ENDOFTABLE in {} table",
                        table_limit - child.end,
                        kind.name()
                    ),
                );
            }
            break;
        }
        if step == MAX_TABLE_RECORDS {
            report.push_error(
                pos,
                Some(child.tcode),
                AuditErrorKind::LimitExceeded,
                format!("{} table record scan limit exceeded", kind.name()),
            );
            hit_limit = true;
            break;
        }

        let count_record = !(kind == TableKind::User && child.tcode == TCODE_USER_TABLE_UUID);
        if count_record {
            record_count = record_count.saturating_add(1);
        }

        match kind {
            TableKind::Properties => {
                if child.tcode == TCODE_PROPERTIES_OPENNURBS_VERSION {
                    report.opennurbs_version = u32::try_from(child.short_value).ok();
                } else if child.tcode == TCODE_PROPERTIES_COMPRESSED_PREVIEWIMAGE {
                    verify_compressed_preview_crc(
                        bytes,
                        length_size,
                        child,
                        options.verify_crc,
                        report,
                    );
                } else if options.verify_crc
                    && matches!(
                        child.tcode,
                        TCODE_PROPERTIES_APPLICATION
                            | TCODE_PROPERTIES_NOTES
                            | TCODE_PROPERTIES_REVISIONHISTORY
                            | TCODE_PROPERTIES_PREVIEWIMAGE
                    )
                {
                    let _ = verify_chunk_crc(bytes, child, report);
                }
            }
            TableKind::Settings => {
                if child.tcode == TCODE_SETTINGS_UNITSANDTOLS {
                    if let Some(units) =
                        parse_units_payload(bytes, child, options.verify_crc, report)
                    {
                        report.units = Some(units);
                    }
                } else if options.verify_crc && child.is_long && (child.tcode & TCODE_CRC) != 0 {
                    report.unverified_crc_count = report.unverified_crc_count.saturating_add(1);
                }
            }
            TableKind::Object => {
                if child.tcode == TCODE_OBJECT_RECORD {
                    let category = scan_object_record(bytes, length_size, child, options, report);
                    report.objects.increment(category);
                } else {
                    report.objects.increment(ObjectCategory::Other);
                }
            }
            TableKind::User => {
                if child.tcode == TCODE_USER_TABLE_UUID && options.verify_crc {
                    verify_user_table_uuid_crc(bytes, length_size, child, report);
                }
            }
            _ => {
                if child.is_long {
                    let starts_with_class = child
                        .end
                        .checked_sub(child.data)
                        .is_some_and(|len| len >= 4)
                        && read_u32_le(bytes, child.data) == Some(TCODE_OPENNURBS_CLASS);
                    if starts_with_class {
                        match read_chunk(bytes, length_size, child.data, child.end) {
                            Ok(class_chunk) => {
                                let _ = scan_opennurbs_class(
                                    bytes,
                                    length_size,
                                    class_chunk,
                                    options,
                                    report,
                                );
                                verify_container_record_trailer(
                                    bytes,
                                    child,
                                    class_chunk.end,
                                    options,
                                    report,
                                );
                            }
                            Err(err) => {
                                record_chunk_read_error(
                                    report,
                                    err,
                                    &format!("{} record", kind.name()),
                                );
                            }
                        }
                    } else if (child.tcode & TCODE_CRC) != 0 {
                        if child.end.saturating_sub(child.data) < 4 {
                            report.push_error(
                                child.start,
                                Some(child.tcode),
                                AuditErrorKind::MalformedPayload,
                                format!("{} record shorter than 4-byte CRC trailer", kind.name()),
                            );
                        } else if options.verify_crc {
                            report.unverified_crc_count =
                                report.unverified_crc_count.saturating_add(1);
                        }
                    }
                }
            }
        }

        if child.end <= pos {
            report.push_error(
                child.start,
                Some(child.tcode),
                AuditErrorKind::InvalidChunkLength,
                format!("non-advancing chunk in {} table", kind.name()),
            );
            hit_error = true;
            break;
        }
        pos = child.end;
    }

    if !has_end_marker && !hit_error && !hit_limit && table_limit == table_declared_end {
        report.push_error(
            table_limit,
            Some(table_tcode),
            AuditErrorKind::MissingEndOfTable,
            format!("{} table missing TCODE_ENDOFTABLE marker", kind.name()),
        );
    }

    report.tables.push(TableSummary {
        kind,
        tcode: table_tcode,
        offset: table_start,
        byte_len: table_limit.saturating_sub(table_start),
        record_count,
        has_end_marker,
    });
}

/// Audit `.3dm` archive bytes with default options (`AuditOptions::default()`).
pub fn audit_3dm_bytes(bytes: &[u8]) -> Audit3dmReport {
    audit_3dm_bytes_with_options(bytes, AuditOptions::default())
}

/// Audit `.3dm` archive bytes with explicit `AuditOptions`, never panicking on
/// truncated, corrupt, oversized, or bad-CRC inputs.
pub fn audit_3dm_bytes_with_options(bytes: &[u8], options: AuditOptions) -> Audit3dmReport {
    let mut report = Audit3dmReport {
        archive_version: None,
        opennurbs_version: None,
        file_size: bytes.len(),
        length_size: None,
        units: None,
        tables: Vec::new(),
        objects: ObjectTypeCounts::default(),
        errors: Vec::new(),
        omitted_errors: 0,
        unverified_crc_count: 0,
    };

    if bytes.is_empty() {
        report.push_error(
            0,
            None,
            AuditErrorKind::EmptyInput,
            "3dm input is empty (0 bytes)".to_owned(),
        );
        return report;
    }

    if bytes.len() > MAX_ARCHIVE_BYTES {
        report.push_error(
            0,
            None,
            AuditErrorKind::LimitExceeded,
            format!(
                "3dm input ({} bytes) exceeds limit ({MAX_ARCHIVE_BYTES} bytes)",
                bytes.len()
            ),
        );
        return report;
    }

    let sig_check_len = bytes.len().min(SIGNATURE.len());
    if bytes.get(..sig_check_len) != Some(&SIGNATURE[..sig_check_len]) {
        report.push_error(
            0,
            None,
            AuditErrorKind::InvalidSignature,
            "invalid 3dm signature (expected \"3D Geometry File Format \")".to_owned(),
        );
        return report;
    }

    if bytes.len() < ARCHIVE_HEADER_LEN {
        report.push_error(
            bytes.len(),
            None,
            AuditErrorKind::TruncatedChunk,
            format!(
                "3dm archive header truncated at {} of {ARCHIVE_HEADER_LEN} bytes",
                bytes.len()
            ),
        );
        return report;
    }

    let Some(version_bytes) = bytes.get(24..32) else {
        report.push_error(
            bytes.len(),
            None,
            AuditErrorKind::TruncatedChunk,
            "3dm archive header missing version field".to_owned(),
        );
        return report;
    };
    let version_text = match std::str::from_utf8(version_bytes) {
        Ok(s) => s.trim(),
        Err(_) => {
            report.push_error(
                24,
                None,
                AuditErrorKind::InvalidVersion,
                "3dm archive version field is not valid UTF-8".to_owned(),
            );
            return report;
        }
    };
    let version: u32 = match version_text.parse() {
        Ok(v) => v,
        Err(_) => {
            report.push_error(
                24,
                None,
                AuditErrorKind::InvalidVersion,
                format!("invalid 3dm archive version {version_text:?}"),
            );
            return report;
        }
    };
    report.archive_version = Some(version);
    if version < 2 {
        report.push_error(
            24,
            None,
            AuditErrorKind::UnsupportedVersion,
            format!("unsupported 3dm archive version {version} (chunked tables require >= 2)"),
        );
        return report;
    }

    let length_size = if version < 50 { 4 } else { 8 };
    report.length_size = Some(length_size);

    let mut pos = ARCHIVE_HEADER_LEN;
    let mut saw_eof = false;
    let mut hit_top_limit = false;

    for step in 0..=MAX_TOP_LEVEL_CHUNKS {
        if pos >= bytes.len() {
            break;
        }
        let chunk = match read_chunk(bytes, length_size, pos, bytes.len()) {
            Ok(c) => c,
            Err(err) => {
                if let ChunkReadError::ExceedsLimit {
                    offset,
                    typecode,
                    data,
                    declared_end,
                    limit,
                } = err
                {
                    record_chunk_read_error(&mut report, err, "archive");
                    if TableKind::from_tcode(typecode).is_some() && data <= limit {
                        scan_table(
                            bytes,
                            length_size,
                            TableSpan {
                                tcode: typecode,
                                start: offset,
                                data,
                                limit,
                                declared_end,
                            },
                            options,
                            &mut report,
                        );
                    }
                } else {
                    record_chunk_read_error(&mut report, err, "archive");
                }
                // Stop scanning past EOF on top-level truncation, but keep errors recorded.
                saw_eof = true;
                break;
            }
        };

        if step == MAX_TOP_LEVEL_CHUNKS && chunk.tcode != TCODE_ENDOFFILE {
            report.push_error(
                pos,
                Some(chunk.tcode),
                AuditErrorKind::LimitExceeded,
                "archive top-level chunk scan limit exceeded".to_owned(),
            );
            hit_top_limit = true;
            break;
        }

        if chunk.tcode == TCODE_ENDOFFILE {
            saw_eof = true;
            let payload_len = chunk.end.saturating_sub(chunk.data);
            if !chunk.is_long || payload_len != length_size {
                report.push_error(
                    chunk.start,
                    Some(chunk.tcode),
                    AuditErrorKind::MalformedPayload,
                    format!(
                        "TCODE_ENDOFFILE payload length {payload_len} does not match expected {length_size} bytes"
                    ),
                );
            } else {
                let recorded_total = if length_size == 8 {
                    read_u64_le(bytes, chunk.data)
                } else {
                    read_u32_le(bytes, chunk.data).map(u64::from)
                };
                if recorded_total != Some(bytes.len() as u64) || chunk.end != bytes.len() {
                    report.push_error(
                        chunk.start,
                        Some(chunk.tcode),
                        AuditErrorKind::EndOfFileLengthMismatch,
                        format!(
                            "TCODE_ENDOFFILE records {:?} bytes at chunk end {} (actual file size {})",
                            recorded_total,
                            chunk.end,
                            bytes.len()
                        ),
                    );
                }
            }
            break;
        }

        if TableKind::from_tcode(chunk.tcode).is_some() {
            if !chunk.is_long {
                report.push_error(
                    chunk.start,
                    Some(chunk.tcode),
                    AuditErrorKind::MalformedPayload,
                    "table chunk is unexpectedly marked as a short chunk".to_owned(),
                );
            } else {
                scan_table(
                    bytes,
                    length_size,
                    TableSpan {
                        tcode: chunk.tcode,
                        start: chunk.start,
                        data: chunk.data,
                        limit: chunk.end,
                        declared_end: chunk.end,
                    },
                    options,
                    &mut report,
                );
            }
        }

        if chunk.end <= pos {
            report.push_error(
                chunk.start,
                Some(chunk.tcode),
                AuditErrorKind::InvalidChunkLength,
                "non-advancing top-level chunk".to_owned(),
            );
            saw_eof = true;
            break;
        }
        pos = chunk.end;
    }

    if !saw_eof && !hit_top_limit {
        report.push_error(
            pos,
            None,
            AuditErrorKind::MissingEndOfFile,
            "missing TCODE_ENDOFFILE marker at end of archive".to_owned(),
        );
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_chunk(dst: &mut Vec<u8>, wide: bool, tcode: u32, payload: &[u8]) {
        dst.extend_from_slice(&tcode.to_le_bytes());
        if wide {
            dst.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        } else {
            dst.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        }
        dst.extend_from_slice(payload);
    }

    fn push_short(dst: &mut Vec<u8>, wide: bool, tcode: u32, value: i64) {
        dst.extend_from_slice(&tcode.to_le_bytes());
        if wide {
            dst.extend_from_slice(&value.to_le_bytes());
        } else {
            dst.extend_from_slice(&(value as i32).to_le_bytes());
        }
    }

    fn push_crc_chunk(dst: &mut Vec<u8>, wide: bool, tcode: u32, payload: &[u8]) {
        let mut body = payload.to_vec();
        body.extend_from_slice(&crc32(payload).to_le_bytes());
        push_chunk(dst, wide, tcode, &body);
    }

    fn make_units_payload(unit_raw: u32) -> Vec<u8> {
        let mut data = 102i32.to_le_bytes().to_vec();
        data.extend_from_slice(&unit_raw.to_le_bytes());
        for tol in [0.01_f64, 0.017_453_292_519_943_295, 0.01] {
            data.extend_from_slice(&tol.to_le_bytes());
        }
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&3u32.to_le_bytes());
        data.extend_from_slice(&1.0f64.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data
    }

    fn make_object_record(
        wide: bool,
        on_object_type: u32,
        uuid: &[u8; 16],
        data: &[u8],
    ) -> Vec<u8> {
        let mut inner_class = Vec::new();
        push_crc_chunk(&mut inner_class, wide, TCODE_OPENNURBS_CLASS_UUID, uuid);
        push_crc_chunk(&mut inner_class, wide, TCODE_OPENNURBS_CLASS_DATA, data);
        push_short(&mut inner_class, wide, TCODE_OPENNURBS_CLASS_END, 0);

        let mut rec = Vec::new();
        push_short(
            &mut rec,
            wide,
            TCODE_OBJECT_RECORD_TYPE,
            i64::from(on_object_type),
        );
        push_chunk(&mut rec, wide, TCODE_OPENNURBS_CLASS, &inner_class);
        push_short(&mut rec, wide, TCODE_OBJECT_RECORD_END, 0);
        rec.extend_from_slice(&crc32(&[]).to_le_bytes());
        rec
    }

    #[test]
    fn valid_v70_archive_reports_exact_counts_and_zero_errors() {
        let wide = true;
        let mut archive = format!("3D Geometry File Format {:>8}", 70).into_bytes();

        let mut props = Vec::new();
        push_short(
            &mut props,
            wide,
            TCODE_PROPERTIES_OPENNURBS_VERSION,
            202310150,
        );
        push_short(&mut props, wide, TCODE_ENDOFTABLE, 0);
        push_chunk(&mut archive, wide, TCODE_PROPERTIES_TABLE, &props);

        let mut settings = Vec::new();
        push_crc_chunk(
            &mut settings,
            wide,
            TCODE_SETTINGS_UNITSANDTOLS,
            &make_units_payload(2),
        );
        push_short(&mut settings, wide, TCODE_ENDOFTABLE, 0);
        push_chunk(&mut archive, wide, TCODE_SETTINGS_TABLE, &settings);

        let mut layers = Vec::new();
        push_chunk(
            &mut layers,
            wide,
            TCODE_TABLEREC | TCODE_CRC | 0x0050,
            &[b'L', b'0', 0, 0, 0, 0],
        );
        push_chunk(
            &mut layers,
            wide,
            TCODE_TABLEREC | TCODE_CRC | 0x0050,
            &[b'L', b'1', 0, 0, 0, 0],
        );
        push_short(&mut layers, wide, TCODE_ENDOFTABLE, 0);
        push_chunk(&mut archive, wide, TCODE_LAYER_TABLE, &layers);

        let mut objects = Vec::new();
        let nurbs_curve_uuid = [
            0xdd, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01,
            0x22, 0xf0,
        ];
        let rec1 = make_object_record(wide, 0x04, &nurbs_curve_uuid, b"curve");
        let rec2 = make_object_record(wide, 0x10, &[2; 16], b"brep");
        push_chunk(&mut objects, wide, TCODE_OBJECT_RECORD, &rec1);
        push_chunk(&mut objects, wide, TCODE_OBJECT_RECORD, &rec2);
        push_short(&mut objects, wide, TCODE_ENDOFTABLE, 0);
        push_chunk(&mut archive, wide, TCODE_OBJECT_TABLE, &objects);

        let total = archive.len() + 12 + 8;
        push_chunk(
            &mut archive,
            wide,
            TCODE_ENDOFFILE,
            &(total as u64).to_le_bytes(),
        );

        let report = audit_3dm_bytes(&archive);
        assert!(
            report.errors.is_empty(),
            "unexpected errors: {:?}",
            report.errors
        );
        assert_eq!(report.archive_version, Some(70));
        assert_eq!(report.opennurbs_version, Some(202310150));
        assert_eq!(
            report.units.as_ref().map(|u| u.unit_system),
            Some(ModelUnitSystem::Millimeters)
        );
        assert_eq!(report.table_count(TableKind::Layer), 2);
        assert_eq!(report.table_count(TableKind::Object), 2);
        assert_eq!(report.objects.curve, 1);
        assert_eq!(report.objects.brep, 1);
        assert_eq!(report.objects.total(), 2);
    }

    #[test]
    fn truncated_archive_reports_failing_offset_without_panic() {
        let mut archive = format!("3D Geometry File Format {:>8}", 80).into_bytes();
        let mut objects = Vec::new();
        let rec = make_object_record(true, 0x04, &[1; 16], b"curve-payload");
        push_chunk(&mut objects, true, TCODE_OBJECT_RECORD, &rec);
        push_short(&mut objects, true, TCODE_ENDOFTABLE, 0);
        let obj_table_offset = archive.len();
        push_chunk(&mut archive, true, TCODE_OBJECT_TABLE, &objects);

        // Truncate inside the object table so the chunk header declares bytes past EOF.
        let truncated = &archive[..obj_table_offset + 20];
        let report = audit_3dm_bytes(truncated);
        assert!(report.has_errors());
        assert!(
            report.errors.iter().any(|e| e.offset == obj_table_offset),
            "expected failing chunk offset {obj_table_offset} in {:?}",
            report.errors
        );
    }
}
