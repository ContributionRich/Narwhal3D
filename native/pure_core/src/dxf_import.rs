//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Clean-room ASCII DXF importer for `DXFImport` (#967).
//!
//! Parses ASCII DXF `HEADER` (`$ACADVER`, `$INSUNITS`, `$MEASUREMENT`),
//! `TABLES` (`LAYER`, `LTYPE`, `UCS`), and `ENTITIES` (`LINE`, `ARC`, `CIRCLE`,
//! `LWPOLYLINE`, `SPLINE`, `3DFACE`, `POLYLINE` including 2D/3D polylines,
//! polyface meshes, and polygon meshes, plus `XDATA` group codes `1000`/`1001`).
//!
//! Exact-geometry guarantees:
//! * `LINE` imports as an exact line segment.
//! * `ARC` imports as an exact circular arc (never tessellated to a polyline).
//! * `CIRCLE` imports as an exact circle.
//! * `LWPOLYLINE` / `POLYLINE` with bulges imports as an exact polycurve
//!   preserving straight segments and exact circular arc segments; when
//!   `wide_polylines_as_surfaces` is enabled and non-zero width is present,
//!   it imports as a planar ribbon surface.
//! * `SPLINE` imports as an exact NURBS curve (degree, knots, control points,
//!   weights preserved).
//! * `3DFACE` and polyface/polygon-mesh `POLYLINE` import as meshes.
//! * `UCS` entries import as named CPlanes.
//! * `XDATA` entries import as object user text (filtering reserved keys).
//! * ACI 7 resolves to `[0, 0, 0]` on light viewport backgrounds and
//!   `[255, 255, 255]` on dark viewport backgrounds via `aci_colors`.

use crate::detmath::DetMath;
use std::collections::{HashMap, HashSet};

use crate::aci_colors::{aci_to_rgb, AciError, Value as AciValue};
use crate::cplane::{cross, frame_init, normalize};
use crate::numparse::UNIT_SYSTEM_MM;
use crate::user_text_policy::is_reserved_internal_key;

/// Conservative admission caps (OURS: bound memory and CPU on malformed files).
pub const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_PAIRS: usize = 2_000_000;
pub const MAX_TABLES_ENTRIES: usize = 65_536;
pub const MAX_ENTITIES: usize = 200_000;
pub const MAX_VERTICES_PER_ENTITY: usize = 65_536;
pub const MAX_XDATA_ENTRIES_PER_ENTITY: usize = 4_096;
pub const MAX_TEXT_BYTES: usize = 16_384;

const BINARY_DXF_SENTINEL: &[u8] = b"AutoCAD Binary DXF\r\n\x1a\0";
const ARBITRARY_AXIS_THRESHOLD: f64 = 1.0 / 64.0;
const GEOM_EPS: f64 = 1.0e-12;

/// Canonical length units supported by DXF `$INSUNITS` and target documents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DxfUnit {
    Unitless,
    Inches,
    Feet,
    Miles,
    Millimeters,
    Centimeters,
    Meters,
    Kilometers,
    Microinches,
    Mils,
    Yards,
    Angstroms,
    Nanometers,
    Microns,
    Decimeters,
    Dekameters,
    Hectometers,
    Gigameters,
    AstronomicalUnits,
    LightYears,
    Parsecs,
    USSurveyFeet,
}

impl DxfUnit {
    /// Map a DXF `$INSUNITS` integer code (0..=21) to a `DxfUnit`.
    pub fn from_insunits(code: i32) -> Option<Self> {
        match code {
            0 => Some(Self::Unitless),
            1 => Some(Self::Inches),
            2 => Some(Self::Feet),
            3 => Some(Self::Miles),
            4 => Some(Self::Millimeters),
            5 => Some(Self::Centimeters),
            6 => Some(Self::Meters),
            7 => Some(Self::Kilometers),
            8 => Some(Self::Microinches),
            9 => Some(Self::Mils),
            10 => Some(Self::Yards),
            11 => Some(Self::Angstroms),
            12 => Some(Self::Nanometers),
            13 => Some(Self::Microns),
            14 => Some(Self::Decimeters),
            15 => Some(Self::Dekameters),
            16 => Some(Self::Hectometers),
            17 => Some(Self::Gigameters),
            18 => Some(Self::AstronomicalUnits),
            19 => Some(Self::LightYears),
            20 => Some(Self::Parsecs),
            21 => Some(Self::USSurveyFeet),
            _ => None,
        }
    }

    /// Canonical `UnitSystem` name matching `numparse::UNIT_SYSTEM_MM`.
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::Unitless => "Unitless",
            Self::Inches => "Inches",
            Self::Feet => "Feet",
            Self::Miles => "Miles",
            Self::Millimeters => "Millimeters",
            Self::Centimeters => "Centimeters",
            Self::Meters => "Meters",
            Self::Kilometers => "Kilometers",
            Self::Microinches => "Microinches",
            Self::Mils => "Mils",
            Self::Yards => "Yards",
            Self::Angstroms => "Angstroms",
            Self::Nanometers => "Nanometers",
            Self::Microns => "Microns",
            Self::Decimeters => "Decimeters",
            Self::Dekameters => "Dekameters",
            Self::Hectometers => "Hectometers",
            Self::Gigameters => "Gigameters",
            Self::AstronomicalUnits => "AstronomicalUnits",
            Self::LightYears => "LightYears",
            Self::Parsecs => "Parsecs",
            Self::USSurveyFeet => "USSurveyFeet",
        }
    }

    /// Millimetres per unit from the single `UNIT_SYSTEM_MM` table (plus US Survey Foot), or `None` for `Unitless`.
    pub fn millimeters_per_unit(self) -> Option<f64> {
        match self {
            Self::Unitless => None,
            Self::USSurveyFeet => Some(1_200_000.0 / 3937.0),
            _ => {
                let name = self.canonical_name();
                UNIT_SYSTEM_MM
                    .iter()
                    .find(|(unit_name, _)| *unit_name == name)
                    .map(|(_, mm)| *mm)
            }
        }
    }

    /// Parse a unit name case-insensitively (supports common abbreviations).
    pub fn parse_name(raw: &str) -> Option<Self> {
        let key = raw.trim().to_ascii_lowercase();
        match key.as_str() {
            "unitless" | "none" | "unspecified" => Some(Self::Unitless),
            "in" | "inch" | "inches" => Some(Self::Inches),
            "ft" | "foot" | "feet" => Some(Self::Feet),
            "mi" | "mile" | "miles" => Some(Self::Miles),
            "mm" | "millimeter" | "millimeters" | "millimetre" | "millimetres" => {
                Some(Self::Millimeters)
            }
            "cm" | "centimeter" | "centimeters" | "centimetre" | "centimetres" => {
                Some(Self::Centimeters)
            }
            "m" | "meter" | "meters" | "metre" | "metres" => Some(Self::Meters),
            "km" | "kilometer" | "kilometers" | "kilometre" | "kilometres" => {
                Some(Self::Kilometers)
            }
            "microinch" | "microinches" => Some(Self::Microinches),
            "mil" | "mils" => Some(Self::Mils),
            "yd" | "yard" | "yards" => Some(Self::Yards),
            "angstrom" | "angstroms" => Some(Self::Angstroms),
            "nm" | "nanometer" | "nanometers" | "nanometre" | "nanometres" => {
                Some(Self::Nanometers)
            }
            "um" | "micron" | "microns" => Some(Self::Microns),
            "dm" | "decimeter" | "decimeters" | "decimetre" | "decimetres" => {
                Some(Self::Decimeters)
            }
            "dam" | "dekameter" | "dekameters" | "decameter" | "decameters" => {
                Some(Self::Dekameters)
            }
            "hm" | "hectometer" | "hectometers" => Some(Self::Hectometers),
            "gm" | "gigameter" | "gigameters" => Some(Self::Gigameters),
            "au" | "astronomicalunit" | "astronomicalunits" => Some(Self::AstronomicalUnits),
            "ly" | "lightyear" | "lightyears" => Some(Self::LightYears),
            "pc" | "parsec" | "parsecs" => Some(Self::Parsecs),
            "ussurveyfeet" | "ussurveyfoot" | "surveyfeet" | "surveyfoot" => {
                Some(Self::USSurveyFeet)
            }
            _ => None,
        }
    }
}

/// Compute the uniform coordinate scale factor from `source` units into `doc` units.
pub fn compute_unit_scale(source: Option<DxfUnit>, doc: DxfUnit) -> Result<f64, DxfImportError> {
    let Some(src) = source else {
        return Ok(1.0);
    };
    let Some(src_mm) = src.millimeters_per_unit() else {
        return Ok(1.0);
    };
    let Some(dst_mm) = doc.millimeters_per_unit() else {
        return Ok(1.0);
    };
    let scale = src_mm / dst_mm;
    if !scale.is_finite() || scale <= 0.0 {
        return Err(DxfImportError::InvalidUnitScale);
    }
    Ok(scale)
}

/// Options controlling `DXFImport` parsing and conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DxfImportOptions {
    pub import_unreferenced_layers: bool,
    pub import_unreferenced_linetypes: bool,
    pub wide_polylines_as_surfaces: bool,
    pub ignore_thickness: bool,
    /// Explicit override for file units; `None` reads `$INSUNITS` from `HEADER`.
    pub file_units: Option<DxfUnit>,
    pub doc_units: DxfUnit,
    /// `true` maps ACI 7 to black `[0, 0, 0]`; `false` maps ACI 7 to white `[255, 255, 255]`.
    pub light_viewport_background: bool,
    pub verbose_bad_object_report: bool,
}

impl Default for DxfImportOptions {
    fn default() -> Self {
        Self {
            import_unreferenced_layers: false,
            import_unreferenced_linetypes: false,
            wide_polylines_as_surfaces: false,
            ignore_thickness: false,
            file_units: None,
            doc_units: DxfUnit::Millimeters,
            light_viewport_background: true,
            verbose_bad_object_report: false,
        }
    }
}

/// Fatal file-level errors that prevent importing the DXF stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DxfImportError {
    InputTooLarge,
    BinaryDxfUnsupported,
    TruncatedStream,
    InvalidGroupCode(String),
    InvalidAcadVersion(String),
    InvalidUnitScale,
    UnsupportedInsunits(i32),
    LimitExceeded(&'static str),
}

/// Color resolution result honoring ByLayer/ByBlock, TrueColor, and ACI 7 background polarity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorValue {
    ByLayer,
    ByBlock,
    Aci {
        index: u8,
        rgb: [u8; 3],
        /// `true` when ACI 10..=255 used the neutral fallback because `aci_colors` defines 1..=9.
        approximated: bool,
    },
    TrueColor([u8; 3]),
}

/// Resolve an ACI index using `crate::aci_colors::aci_to_rgb` and viewport background polarity.
pub fn resolve_aci_color(aci: i32, light_viewport_background: bool) -> ColorValue {
    let abs_aci = aci.unsigned_abs();
    match abs_aci {
        0 => ColorValue::ByBlock,
        256 => ColorValue::ByLayer,
        7 => ColorValue::Aci {
            index: 7,
            rgb: if light_viewport_background {
                [0, 0, 0]
            } else {
                [255, 255, 255]
            },
            approximated: false,
        },
        1..=9 => match aci_to_rgb(AciValue::Int(i128::from(abs_aci))) {
            Ok(rgb) => ColorValue::Aci {
                index: abs_aci as u8,
                rgb,
                approximated: false,
            },
            Err(_) => ColorValue::Aci {
                index: abs_aci as u8,
                rgb: [128, 128, 128],
                approximated: true,
            },
        },
        10..=255 => match aci_to_rgb(AciValue::Int(i128::from(abs_aci))) {
            Ok(rgb) => ColorValue::Aci {
                index: abs_aci as u8,
                rgb,
                approximated: false,
            },
            Err(AciError::NotImplemented) | Err(_) => ColorValue::Aci {
                index: abs_aci as u8,
                rgb: [128, 128, 128],
                approximated: true,
            },
        },
        _ => ColorValue::ByLayer,
    }
}

/// Unpack a 24-bit DXF group-code-420 integer into `[r, g, b]`.
pub fn unpack_true_color(raw: i32) -> Option<[u8; 3]> {
    if !(0..=0x00FF_FFFF).contains(&raw) {
        return None;
    }
    Some([
        ((raw >> 16) & 0xFF) as u8,
        ((raw >> 8) & 0xFF) as u8,
        (raw & 0xFF) as u8,
    ])
}

/// Exact circular arc data in WCS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArcData {
    pub center: [f64; 3],
    pub radius: f64,
    pub x_axis: [f64; 3],
    pub y_axis: [f64; 3],
    pub normal: [f64; 3],
    pub start_angle_rad: f64,
    pub end_angle_rad: f64,
    pub sweep_rad: f64,
    pub start_point: [f64; 3],
    pub mid_point: [f64; 3],
    pub end_point: [f64; 3],
}

/// Exact circle data in WCS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CircleData {
    pub center: [f64; 3],
    pub radius: f64,
    pub x_axis: [f64; 3],
    pub y_axis: [f64; 3],
    pub normal: [f64; 3],
}

/// Exact polycurve segment (line or circular arc).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PolycurveSegment {
    Line { start: [f64; 3], end: [f64; 3] },
    Arc(ArcData),
}

/// Exact NURBS curve data preserved directly from DXF `SPLINE`.
#[derive(Clone, Debug, PartialEq)]
pub struct NurbsCurveData {
    pub degree: usize,
    pub rational: bool,
    pub closed: bool,
    pub knots: Vec<f64>,
    pub control_points: Vec<[f64; 3]>,
    pub weights: Vec<f64>,
}

/// One ribbon segment of a wide polyline converted to a planar surface.
#[derive(Clone, Debug, PartialEq)]
pub struct RibbonSegment {
    pub centerline: PolycurveSegment,
    pub start_width: f64,
    pub end_width: f64,
    pub left_start: [f64; 3],
    pub left_end: [f64; 3],
    pub right_start: [f64; 3],
    pub right_end: [f64; 3],
}

/// Planar surface derived from a wide `LWPOLYLINE` / `POLYLINE`.
#[derive(Clone, Debug, PartialEq)]
pub struct WidePolylineSurface {
    pub normal: [f64; 3],
    pub closed: bool,
    pub segments: Vec<RibbonSegment>,
    /// Triangular bevel/corner fills closing any bend where adjacent segments are not mitered.
    pub corner_fills: Vec<[[f64; 3]; 3]>,
}

/// Mesh face indices (0-based into `MeshData::vertices`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshFace {
    Tri([usize; 3]),
    Quad([usize; 4]),
}

/// Mesh geometry for `3DFACE` and polyface/polygon `POLYLINE`.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshData {
    pub vertices: Vec<[f64; 3]>,
    pub faces: Vec<MeshFace>,
}

/// Exact imported entity geometry variant.
#[derive(Clone, Debug, PartialEq)]
pub enum ImportedGeometry {
    Line {
        start: [f64; 3],
        end: [f64; 3],
    },
    Arc(ArcData),
    Circle(CircleData),
    Polyline {
        points: Vec<[f64; 3]>,
        closed: bool,
    },
    Polycurve {
        segments: Vec<PolycurveSegment>,
        closed: bool,
    },
    PlanarSurface(WidePolylineSurface),
    NurbsCurve(NurbsCurveData),
    Mesh(MeshData),
}

/// Object user-text entry imported from DXF `XDATA`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserTextEntry {
    pub key: String,
    pub value: String,
}

/// One imported entity with attributes, optional thickness, and XDATA user text.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportedEntity {
    pub entity_index: usize,
    pub handle: Option<String>,
    pub layer: String,
    pub linetype: Option<String>,
    pub color: ColorValue,
    pub resolved_rgb: [u8; 3],
    pub thickness: Option<f64>,
    pub user_text: Vec<UserTextEntry>,
    pub geometry: ImportedGeometry,
}

/// Imported DXF `LAYER` table entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedLayer {
    pub name: String,
    pub color: ColorValue,
    pub resolved_rgb: [u8; 3],
    pub linetype: String,
    pub frozen: bool,
    pub locked: bool,
    pub is_off: bool,
    pub is_referenced: bool,
}

/// Imported DXF `LTYPE` table entry.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportedLinetype {
    pub name: String,
    pub description: String,
    pub total_pattern_length: f64,
    pub dashes: Vec<f64>,
    pub is_referenced: bool,
}

/// Imported DXF `UCS` table entry mapped to a named CPlane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImportedCPlaneFrame {
    pub origin: [f64; 3],
    pub x_axis: [f64; 3],
    pub y_axis: [f64; 3],
    pub z_axis: [f64; 3],
}

/// Named CPlane created from a DXF `UCS` table entry.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportedCPlane {
    pub name: String,
    pub frame: ImportedCPlaneFrame,
}

/// Diagnostic for a malformed or degenerate entity/table record skipped during import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadObjectDiagnostic {
    pub record_kind: String,
    pub entity_index: Option<usize>,
    pub handle: Option<String>,
    pub layer: Option<String>,
    pub reason: String,
    pub detail: Option<String>,
}

/// Count of unsupported entity types encountered in `ENTITIES`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkippedEntityCount {
    pub entity_type: String,
    pub count: usize,
}

/// Complete deterministic output of a `DXFImport` pass.
#[derive(Clone, Debug, PartialEq)]
pub struct DxfImportResult {
    pub acad_version: Option<String>,
    pub header_insunits: Option<i32>,
    pub header_measurement: Option<i32>,
    pub source_units: Option<DxfUnit>,
    pub doc_units: DxfUnit,
    pub unit_scale: f64,
    pub layers: Vec<ImportedLayer>,
    pub linetypes: Vec<ImportedLinetype>,
    pub cplanes: Vec<ImportedCPlane>,
    pub entities: Vec<ImportedEntity>,
    pub bad_objects: Vec<BadObjectDiagnostic>,
    pub bad_object_report: Vec<String>,
    pub skipped_entities: Vec<SkippedEntityCount>,
}

#[derive(Clone, Copy)]
struct Pair<'a> {
    code: i32,
    value: &'a [u8],
}

fn split_dxf_lines<'a>(data: &'a [u8]) -> Result<Vec<&'a [u8]>, DxfImportError> {
    let max_lines = 2usize.saturating_mul(MAX_PAIRS);
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let push_line = |out: &mut Vec<&'a [u8]>, slice: &'a [u8]| -> Result<(), DxfImportError> {
        if out.len() >= max_lines {
            return Err(DxfImportError::LimitExceeded("DXF group-code pair limit"));
        }
        out.push(slice);
        Ok(())
    };
    while i < data.len() {
        match data[i] {
            b'\n' => {
                push_line(&mut out, &data[start..i])?;
                i += 1;
                start = i;
            }
            b'\r' => {
                push_line(&mut out, &data[start..i])?;
                i += 1;
                if i < data.len() && data[i] == b'\n' {
                    i += 1;
                }
                start = i;
            }
            _ => i += 1,
        }
    }
    if start < data.len() {
        push_line(&mut out, &data[start..])?;
    }
    Ok(out)
}

const CP1252_80_9F: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextEncoding {
    Utf8,
    Windows1252,
}

fn decode_cp1252(raw: &[u8]) -> String {
    raw.iter()
        .map(|&b| match b {
            0x80..=0x9F => CP1252_80_9F[(b - 0x80) as usize],
            _ => b as char,
        })
        .collect()
}

fn decode_text_with(raw: &[u8], enc: TextEncoding) -> String {
    match std::str::from_utf8(raw) {
        Ok(s) => s.to_owned(),
        Err(_) => match enc {
            TextEncoding::Utf8 => raw.iter().map(|&b| b as char).collect(),
            TextEncoding::Windows1252 => decode_cp1252(raw),
        },
    }
}

fn decode_text(raw: &[u8]) -> String {
    decode_text_with(raw, TextEncoding::Utf8)
}

fn parse_i32(raw: &[u8]) -> Option<i32> {
    std::str::from_utf8(raw).ok()?.trim().parse::<i32>().ok()
}

fn parse_f64(raw: &[u8]) -> Option<f64> {
    let v = std::str::from_utf8(raw).ok()?.trim().parse::<f64>().ok()?;
    v.is_finite().then_some(v)
}

struct DxfSections {
    header: Option<(usize, usize)>,
    tables: Option<(usize, usize)>,
    entities: Option<(usize, usize)>,
}

fn parse_dxf_sections(pairs: &[Pair<'_>]) -> Result<DxfSections, DxfImportError> {
    if pairs.is_empty() {
        return Err(DxfImportError::TruncatedStream);
    }
    let mut sections = DxfSections {
        header: None,
        tables: None,
        entities: None,
    };
    let mut i = 0usize;
    let mut saw_eof = false;
    while i < pairs.len() {
        if pairs[i].code == 0 {
            let tag = pairs[i].value.trim_ascii();
            if tag == b"SECTION" {
                if i + 1 >= pairs.len() || pairs[i + 1].code != 2 {
                    return Err(DxfImportError::TruncatedStream);
                }
                let sec_name = pairs[i + 1].value.trim_ascii();
                let mut j = i + 2;
                let mut closed = false;
                while j < pairs.len() {
                    if pairs[j].code == 0 {
                        let inner = pairs[j].value.trim_ascii();
                        if inner == b"SECTION" || inner == b"EOF" {
                            return Err(DxfImportError::TruncatedStream);
                        }
                        if inner == b"ENDSEC" {
                            closed = true;
                            break;
                        }
                    }
                    j += 1;
                }
                if !closed {
                    return Err(DxfImportError::TruncatedStream);
                }
                let range = (i + 2, j);
                if sec_name == b"HEADER" && sections.header.is_none() {
                    sections.header = Some(range);
                } else if sec_name == b"TABLES" && sections.tables.is_none() {
                    sections.tables = Some(range);
                } else if sec_name == b"ENTITIES" && sections.entities.is_none() {
                    sections.entities = Some(range);
                }
                i = j + 1;
                continue;
            } else if tag == b"EOF" {
                saw_eof = true;
                let mut k = i + 1;
                while k < pairs.len() {
                    if pairs[k].code == 0 && pairs[k].value.trim_ascii() == b"SECTION" {
                        return Err(DxfImportError::TruncatedStream);
                    }
                    k += 1;
                }
                break;
            }
        }
        i += 1;
    }
    if !saw_eof {
        return Err(DxfImportError::TruncatedStream);
    }
    Ok(sections)
}

fn next_code0(pairs: &[Pair<'_>], start: usize, hi: usize) -> usize {
    let mut j = start;
    while j < hi && pairs[j].code != 0 {
        j += 1;
    }
    j
}

/// DXF Arbitrary Axis Algorithm converting OCS normal `extrusion` into `(x_axis, y_axis, normal)`.
fn ocs_axes(extrusion: [f64; 3]) -> Option<([f64; 3], [f64; 3], [f64; 3])> {
    let n = normalize(extrusion)?;
    let world_ref =
        if n[0].abs() < ARBITRARY_AXIS_THRESHOLD && n[1].abs() < ARBITRARY_AXIS_THRESHOLD {
            [0.0, 1.0, 0.0]
        } else {
            [0.0, 0.0, 1.0]
        };
    let x_axis = normalize(cross(world_ref, n)?)?;
    let y_axis = normalize(cross(n, x_axis)?)?;
    Some((x_axis, y_axis, n))
}

fn ocs_point_to_wcs(
    p: [f64; 3],
    x_axis: [f64; 3],
    y_axis: [f64; 3],
    normal: [f64; 3],
    scale: f64,
) -> Option<[f64; 3]> {
    let out = [
        (p[0] * x_axis[0] + p[1] * y_axis[0] + p[2] * normal[0]) * scale,
        (p[0] * x_axis[1] + p[1] * y_axis[1] + p[2] * normal[1]) * scale,
        (p[0] * x_axis[2] + p[1] * y_axis[2] + p[2] * normal[2]) * scale,
    ];
    out.iter().all(|v| v.is_finite()).then_some(out)
}

fn scale_point(p: [f64; 3], scale: f64) -> Option<[f64; 3]> {
    let out = [p[0] * scale, p[1] * scale, p[2] * scale];
    out.iter().all(|v| v.is_finite()).then_some(out)
}

fn eval_arc_point(
    center: [f64; 3],
    radius: f64,
    x_axis: [f64; 3],
    y_axis: [f64; 3],
    angle_rad: f64,
) -> [f64; 3] {
    let (s, c) = angle_rad.dsin_cos();
    [
        center[0] + radius * (c * x_axis[0] + s * y_axis[0]),
        center[1] + radius * (c * x_axis[1] + s * y_axis[1]),
        center[2] + radius * (c * x_axis[2] + s * y_axis[2]),
    ]
}

fn arc_data_is_finite(arc: &ArcData) -> bool {
    arc.center.iter().all(|v| v.is_finite())
        && arc.radius.is_finite()
        && arc.radius > 0.0
        && arc.x_axis.iter().all(|v| v.is_finite())
        && arc.y_axis.iter().all(|v| v.is_finite())
        && arc.normal.iter().all(|v| v.is_finite())
        && arc.start_angle_rad.is_finite()
        && arc.end_angle_rad.is_finite()
        && arc.sweep_rad.is_finite()
        && arc.start_point.iter().all(|v| v.is_finite())
        && arc.mid_point.iter().all(|v| v.is_finite())
        && arc.end_point.iter().all(|v| v.is_finite())
}

fn build_arc_from_ocs(
    center_ocs: [f64; 3],
    radius_ocs: f64,
    start_deg: f64,
    end_deg: f64,
    extrusion: [f64; 3],
    scale: f64,
) -> Result<ArcData, &'static str> {
    if !radius_ocs.is_finite() || radius_ocs <= 0.0 {
        return Err("arc radius must be finite and positive");
    }
    if !start_deg.is_finite() || !end_deg.is_finite() {
        return Err("arc angles must be finite");
    }
    let (x_axis, y_axis, normal) =
        ocs_axes(extrusion).ok_or("arc extrusion vector is degenerate")?;
    let center = ocs_point_to_wcs(center_ocs, x_axis, y_axis, normal, scale)
        .ok_or("arc center overflows model scale")?;
    let radius = radius_ocs * scale;
    if !radius.is_finite() || radius <= 0.0 {
        return Err("scaled arc radius is not finite and positive");
    }
    let norm_start_deg = start_deg.rem_euclid(360.0);
    let norm_end_deg = end_deg.rem_euclid(360.0);
    let mut sweep_deg = (norm_end_deg - norm_start_deg).rem_euclid(360.0);
    if sweep_deg == 0.0 {
        sweep_deg = 360.0;
    }
    let start_rad = norm_start_deg.to_radians();
    let sweep_rad = sweep_deg.to_radians();
    let end_rad = start_rad + sweep_rad;
    let start_point = eval_arc_point(center, radius, x_axis, y_axis, start_rad);
    let mid_point = eval_arc_point(center, radius, x_axis, y_axis, start_rad + 0.5 * sweep_rad);
    let end_point = eval_arc_point(center, radius, x_axis, y_axis, end_rad);
    let arc = ArcData {
        center,
        radius,
        x_axis,
        y_axis,
        normal,
        start_angle_rad: start_rad,
        end_angle_rad: end_rad,
        sweep_rad,
        start_point,
        mid_point,
        end_point,
    };
    if !arc_data_is_finite(&arc) {
        return Err("derived arc geometry is not finite");
    }
    Ok(arc)
}

fn bulge_segment_arc(
    p0_ocs: [f64; 3],
    p1_ocs: [f64; 3],
    bulge: f64,
    x_axis: [f64; 3],
    y_axis: [f64; 3],
    normal: [f64; 3],
    scale: f64,
) -> Result<PolycurveSegment, &'static str> {
    let p0_wcs = ocs_point_to_wcs(p0_ocs, x_axis, y_axis, normal, scale)
        .ok_or("segment start overflows model scale")?;
    let p1_wcs = ocs_point_to_wcs(p1_ocs, x_axis, y_axis, normal, scale)
        .ok_or("segment end overflows model scale")?;
    let dx = p1_ocs[0] - p0_ocs[0];
    let dy = p1_ocs[1] - p0_ocs[1];
    let chord = dx.dhypot(dy);
    let scaled_chord = chord * scale;
    if bulge.abs() <= GEOM_EPS {
        return Ok(PolycurveSegment::Line {
            start: p0_wcs,
            end: p1_wcs,
        });
    }
    if !chord.is_finite() || !scaled_chord.is_finite() || scaled_chord <= GEOM_EPS {
        return Err("bulge segment has zero-length chord");
    }
    let theta = 4.0 * bulge.datan();
    let radius_ocs = chord * (1.0 + bulge * bulge) / (4.0 * bulge.abs());
    let radius = radius_ocs * scale;
    if !radius.is_finite() || radius <= 0.0 {
        return Err("bulge arc radius is not finite and positive");
    }
    let mid_ocs = [
        0.5 * (p0_ocs[0] + p1_ocs[0]),
        0.5 * (p0_ocs[1] + p1_ocs[1]),
        0.5 * (p0_ocs[2] + p1_ocs[2]),
    ];
    let apothem = chord * (1.0 - bulge * bulge) / (4.0 * bulge);
    let nx = -dy / chord;
    let ny = dx / chord;
    let center_ocs = [
        mid_ocs[0] + apothem * nx,
        mid_ocs[1] + apothem * ny,
        mid_ocs[2],
    ];
    let center = ocs_point_to_wcs(center_ocs, x_axis, y_axis, normal, scale)
        .ok_or("bulge arc center overflows model scale")?;
    let start_rad = (p0_ocs[1] - center_ocs[1]).datan2(p0_ocs[0] - center_ocs[0]);
    let end_rad = start_rad + theta;
    let mid_point = eval_arc_point(center, radius, x_axis, y_axis, start_rad + 0.5 * theta);
    let arc = ArcData {
        center,
        radius,
        x_axis,
        y_axis,
        normal,
        start_angle_rad: start_rad,
        end_angle_rad: end_rad,
        sweep_rad: theta,
        start_point: p0_wcs,
        mid_point,
        end_point: p1_wcs,
    };
    if !arc_data_is_finite(&arc) {
        return Err("derived bulge arc geometry is not finite");
    }
    Ok(PolycurveSegment::Arc(arc))
}

struct EntityCommon {
    handle: Option<String>,
    layer: String,
    linetype: Option<String>,
    aci: i32,
    true_color: Option<[u8; 3]>,
    thickness: Option<f64>,
    extrusion: [f64; 3],
    user_text: Vec<UserTextEntry>,
}

impl Default for EntityCommon {
    fn default() -> Self {
        Self {
            handle: None,
            layer: "0".to_owned(),
            linetype: None,
            aci: 256, // ByLayer by DXF default
            true_color: None,
            thickness: None,
            extrusion: [0.0, 0.0, 1.0],
            user_text: Vec::new(),
        }
    }
}

const MAX_XDATA_APP_BYTES: usize = 255;
const MAX_XDATA_ENTITY_BYTES: usize = 65_536;

struct XDataCollector {
    enc: TextEncoding,
    current_app: Option<String>,
    per_app_counts: HashMap<String, usize>,
    total_bytes: usize,
    entries: Vec<UserTextEntry>,
}

impl XDataCollector {
    fn new(enc: TextEncoding) -> Self {
        Self {
            enc,
            current_app: None,
            per_app_counts: HashMap::new(),
            total_bytes: 0,
            entries: Vec::new(),
        }
    }

    fn feed(&mut self, code: i32, value: &[u8]) -> Result<(), &'static str> {
        match code {
            1001 => {
                let app = decode_text_with(value, self.enc).trim().to_owned();
                if app.len() > MAX_XDATA_APP_BYTES {
                    return Err("XDATA application name exceeds 255-byte limit");
                }
                if !app.is_empty() {
                    self.current_app = Some(app);
                }
            }
            1000 => {
                if self.entries.len() >= MAX_XDATA_ENTRIES_PER_ENTITY {
                    return Err("XDATA entry count exceeds limit");
                }
                let raw_val = decode_text_with(value, self.enc);
                if raw_val.len() > MAX_TEXT_BYTES {
                    return Err("XDATA string exceeds text limit");
                }
                let app = self
                    .current_app
                    .clone()
                    .unwrap_or_else(|| "ACAD".to_owned());
                let count = self.per_app_counts.entry(app.clone()).or_insert(0);
                let raw_key = if *count == 0 {
                    app.clone()
                } else {
                    format!("{app}[{}]", *count)
                };
                *count += 1;
                let key = if is_reserved_internal_key(&raw_key) {
                    format!("xdata:{raw_key}")
                } else {
                    raw_key
                };
                self.total_bytes = self
                    .total_bytes
                    .checked_add(key.len())
                    .and_then(|b| b.checked_add(raw_val.len()))
                    .ok_or("XDATA byte count overflows")?;
                if self.total_bytes > MAX_XDATA_ENTITY_BYTES {
                    return Err("XDATA entity byte budget exceeded");
                }
                self.entries.push(UserTextEntry {
                    key,
                    value: raw_val,
                });
            }
            _ => {}
        }
        Ok(())
    }
}

fn parse_common(
    pairs: &[Pair<'_>],
    ignore_thickness: bool,
    scale: f64,
    enc: TextEncoding,
) -> Result<EntityCommon, &'static str> {
    let mut out = EntityCommon::default();
    let mut xdata = XDataCollector::new(enc);
    for &pair in pairs {
        match pair.code {
            5 => {
                let h = decode_text_with(pair.value, enc).trim().to_owned();
                if !h.is_empty() {
                    out.handle = Some(h);
                }
            }
            6 => {
                let lt = decode_text_with(pair.value, enc).trim().to_owned();
                if !lt.is_empty() {
                    out.linetype = Some(lt);
                }
            }
            8 => {
                let layer = decode_text_with(pair.value, enc).trim().to_owned();
                if !layer.is_empty() {
                    out.layer = layer;
                }
            }
            39 if !ignore_thickness => {
                let t = parse_f64(pair.value).ok_or("invalid thickness value")?;
                if t.abs() > GEOM_EPS {
                    let scaled = t * scale;
                    if !scaled.is_finite() {
                        return Err("scaled thickness overflows");
                    }
                    out.thickness = Some(scaled);
                }
            }
            62 => {
                out.aci = parse_i32(pair.value).ok_or("invalid ACI color index")?;
            }
            420 => {
                let raw = parse_i32(pair.value).ok_or("invalid true-color value")?;
                out.true_color = Some(unpack_true_color(raw).ok_or("true-color out of range")?);
            }
            210 => out.extrusion[0] = parse_f64(pair.value).ok_or("invalid extrusion X")?,
            220 => out.extrusion[1] = parse_f64(pair.value).ok_or("invalid extrusion Y")?,
            230 => out.extrusion[2] = parse_f64(pair.value).ok_or("invalid extrusion Z")?,
            1000..=1071 => xdata.feed(pair.code, pair.value)?,
            _ => {}
        }
    }
    out.user_text = xdata.entries;
    Ok(out)
}

fn resolve_entity_color(
    common: &EntityCommon,
    layer_colors: &HashMap<String, [u8; 3]>,
    light_bg: bool,
) -> (ColorValue, [u8; 3]) {
    if let Some(rgb) = common.true_color {
        return (ColorValue::TrueColor(rgb), rgb);
    }
    let layer_key = common.layer.to_ascii_lowercase();
    let aci7_rgb = if light_bg { [0, 0, 0] } else { [255, 255, 255] };
    let layer_rgb = layer_colors.get(&layer_key).copied().unwrap_or(aci7_rgb);
    match resolve_aci_color(common.aci, light_bg) {
        ColorValue::ByLayer => (ColorValue::ByLayer, layer_rgb),
        ColorValue::ByBlock => (ColorValue::ByBlock, aci7_rgb),
        c @ ColorValue::Aci { rgb, .. } => (c, rgb),
        c @ ColorValue::TrueColor(rgb) => (c, rgb),
    }
}

fn parse_line_entity(pairs: &[Pair<'_>], scale: f64) -> Result<ImportedGeometry, &'static str> {
    let mut p0 = [0.0; 3];
    let mut p1 = [0.0; 3];
    let mut has_x0 = false;
    let mut has_y0 = false;
    let mut has_x1 = false;
    let mut has_y1 = false;
    for &p in pairs {
        match p.code {
            10 if !has_x0 => {
                p0[0] = parse_f64(p.value).ok_or("invalid LINE start X")?;
                has_x0 = true;
            }
            20 if !has_y0 => {
                p0[1] = parse_f64(p.value).ok_or("invalid LINE start Y")?;
                has_y0 = true;
            }
            30 => p0[2] = parse_f64(p.value).ok_or("invalid LINE start Z")?,
            11 if !has_x1 => {
                p1[0] = parse_f64(p.value).ok_or("invalid LINE end X")?;
                has_x1 = true;
            }
            21 if !has_y1 => {
                p1[1] = parse_f64(p.value).ok_or("invalid LINE end Y")?;
                has_y1 = true;
            }
            31 => p1[2] = parse_f64(p.value).ok_or("invalid LINE end Z")?,
            _ => {}
        }
    }
    if !has_x0 || !has_y0 || !has_x1 || !has_y1 {
        return Err("LINE missing required start/end coordinates");
    }
    let start = scale_point(p0, scale).ok_or("LINE start overflows scale")?;
    let end = scale_point(p1, scale).ok_or("LINE end overflows scale")?;
    Ok(ImportedGeometry::Line { start, end })
}

fn parse_circle_entity(
    pairs: &[Pair<'_>],
    extrusion: [f64; 3],
    scale: f64,
) -> Result<ImportedGeometry, &'static str> {
    let mut center_ocs = [0.0; 3];
    let mut radius_ocs: Option<f64> = None;
    let mut has_x = false;
    let mut has_y = false;
    for &p in pairs {
        match p.code {
            10 if !has_x => {
                center_ocs[0] = parse_f64(p.value).ok_or("invalid CIRCLE center X")?;
                has_x = true;
            }
            20 if !has_y => {
                center_ocs[1] = parse_f64(p.value).ok_or("invalid CIRCLE center Y")?;
                has_y = true;
            }
            30 => center_ocs[2] = parse_f64(p.value).ok_or("invalid CIRCLE center Z")?,
            40 if radius_ocs.is_none() => {
                radius_ocs = Some(parse_f64(p.value).ok_or("invalid CIRCLE radius")?);
            }
            _ => {}
        }
    }
    if !has_x || !has_y {
        return Err("CIRCLE missing center coordinates");
    }
    let r_ocs = radius_ocs.ok_or("CIRCLE missing radius")?;
    if r_ocs <= 0.0 {
        return Err("CIRCLE radius must be positive");
    }
    let (x_axis, y_axis, normal) = ocs_axes(extrusion).ok_or("CIRCLE extrusion degenerate")?;
    let center = ocs_point_to_wcs(center_ocs, x_axis, y_axis, normal, scale)
        .ok_or("CIRCLE center overflows scale")?;
    let radius = r_ocs * scale;
    if !radius.is_finite() || radius <= 0.0 {
        return Err("scaled CIRCLE radius is invalid");
    }
    Ok(ImportedGeometry::Circle(CircleData {
        center,
        radius,
        x_axis,
        y_axis,
        normal,
    }))
}

fn parse_arc_entity(
    pairs: &[Pair<'_>],
    extrusion: [f64; 3],
    scale: f64,
) -> Result<ImportedGeometry, &'static str> {
    let mut center_ocs = [0.0; 3];
    let mut radius_ocs: Option<f64> = None;
    let mut start_deg: Option<f64> = None;
    let mut end_deg: Option<f64> = None;
    let mut has_x = false;
    let mut has_y = false;
    for &p in pairs {
        match p.code {
            10 if !has_x => {
                center_ocs[0] = parse_f64(p.value).ok_or("invalid ARC center X")?;
                has_x = true;
            }
            20 if !has_y => {
                center_ocs[1] = parse_f64(p.value).ok_or("invalid ARC center Y")?;
                has_y = true;
            }
            30 => center_ocs[2] = parse_f64(p.value).ok_or("invalid ARC center Z")?,
            40 if radius_ocs.is_none() => {
                radius_ocs = Some(parse_f64(p.value).ok_or("invalid ARC radius")?);
            }
            50 if start_deg.is_none() => {
                start_deg = Some(parse_f64(p.value).ok_or("invalid ARC start angle")?);
            }
            51 if end_deg.is_none() => {
                end_deg = Some(parse_f64(p.value).ok_or("invalid ARC end angle")?);
            }
            _ => {}
        }
    }
    if !has_x || !has_y {
        return Err("ARC missing center coordinates");
    }
    let arc = build_arc_from_ocs(
        center_ocs,
        radius_ocs.ok_or("ARC missing radius")?,
        start_deg.ok_or("ARC missing start angle")?,
        end_deg.ok_or("ARC missing end angle")?,
        extrusion,
        scale,
    )?;
    Ok(ImportedGeometry::Arc(arc))
}

#[derive(Clone, Copy)]
struct PolyVertexOcs {
    point: [f64; 3],
    bulge: f64,
    start_width: Option<f64>,
    end_width: Option<f64>,
}

fn miter_intersect_in_plane(
    p0: [f64; 3],
    d0: [f64; 3],
    p1: [f64; 3],
    d1: [f64; 3],
    corner: [f64; 3],
    normal: [f64; 3],
    max_offset: f64,
) -> Option<[f64; 3]> {
    let c01 = cross(d0, d1)?;
    let denom = c01[0] * normal[0] + c01[1] * normal[1] + c01[2] * normal[2];
    if !denom.is_finite() || denom.abs() <= 1.0e-9 {
        return None;
    }
    let dp = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
    let c_dp_d1 = cross(dp, d1)?;
    let t = (c_dp_d1[0] * normal[0] + c_dp_d1[1] * normal[1] + c_dp_d1[2] * normal[2]) / denom;
    if !t.is_finite() {
        return None;
    }
    let hit = [p0[0] + t * d0[0], p0[1] + t * d0[1], p0[2] + t * d0[2]];
    if !hit.iter().all(|v| v.is_finite()) {
        return None;
    }
    let dx = hit[0] - corner[0];
    let dy = hit[1] - corner[1];
    let dz = hit[2] - corner[2];
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
    if !dist.is_finite() || dist > max_offset {
        return None;
    }
    Some(hit)
}

fn miter_join_ribbon_segments(
    segments: &mut [RibbonSegment],
    closed: bool,
    normal: [f64; 3],
) -> Vec<[[f64; 3]; 3]> {
    let mut corner_fills = Vec::new();
    let n = segments.len();
    if n < 2 {
        return corner_fills;
    }
    let join_count = if closed { n } else { n - 1 };
    for i in 0..join_count {
        let j = (i + 1) % n;
        let (Some(seg_a), Some(seg_b)) = (segments.get(i), segments.get(j)) else {
            continue;
        };
        let corner = match &seg_a.centerline {
            PolycurveSegment::Line { end, .. } => *end,
            PolycurveSegment::Arc(a) => a.end_point,
        };
        let max_offset = (seg_a.end_width.max(seg_b.start_width) * 2.0).max(GEOM_EPS);
        let (new_left, new_right) = if matches!(seg_a.centerline, PolycurveSegment::Line { .. })
            && matches!(seg_b.centerline, PolycurveSegment::Line { .. })
        {
            let nl = if let (Some(dl0), Some(dl1)) = (
                normalize([
                    seg_a.left_end[0] - seg_a.left_start[0],
                    seg_a.left_end[1] - seg_a.left_start[1],
                    seg_a.left_end[2] - seg_a.left_start[2],
                ]),
                normalize([
                    seg_b.left_end[0] - seg_b.left_start[0],
                    seg_b.left_end[1] - seg_b.left_start[1],
                    seg_b.left_end[2] - seg_b.left_start[2],
                ]),
            ) {
                miter_intersect_in_plane(
                    seg_a.left_end,
                    dl0,
                    seg_b.left_start,
                    dl1,
                    corner,
                    normal,
                    max_offset,
                )
            } else {
                None
            };
            let nr = if let (Some(dr0), Some(dr1)) = (
                normalize([
                    seg_a.right_end[0] - seg_a.right_start[0],
                    seg_a.right_end[1] - seg_a.right_start[1],
                    seg_a.right_end[2] - seg_a.right_start[2],
                ]),
                normalize([
                    seg_b.right_end[0] - seg_b.right_start[0],
                    seg_b.right_end[1] - seg_b.right_start[1],
                    seg_b.right_end[2] - seg_b.right_start[2],
                ]),
            ) {
                miter_intersect_in_plane(
                    seg_a.right_end,
                    dr0,
                    seg_b.right_start,
                    dr1,
                    corner,
                    normal,
                    max_offset,
                )
            } else {
                None
            };
            (nl, nr)
        } else {
            (None, None)
        };

        let mut joined_left = false;
        let mut joined_right = false;
        if let Some(hit) = new_left {
            if let Some(s) = segments.get_mut(i) {
                s.left_end = hit;
            }
            if let Some(s) = segments.get_mut(j) {
                s.left_start = hit;
            }
            joined_left = true;
        }
        if let Some(hit) = new_right {
            if let Some(s) = segments.get_mut(i) {
                s.right_end = hit;
            }
            if let Some(s) = segments.get_mut(j) {
                s.right_start = hit;
            }
            joined_right = true;
        }

        if !joined_left {
            if let (Some(a), Some(b)) = (segments.get(i), segments.get(j)) {
                if !points_nearly_equal(a.left_end, b.left_start) {
                    corner_fills.push([corner, a.left_end, b.left_start]);
                }
            }
        }
        if !joined_right {
            if let (Some(a), Some(b)) = (segments.get(i), segments.get(j)) {
                if !points_nearly_equal(a.right_end, b.right_start) {
                    corner_fills.push([corner, a.right_end, b.right_start]);
                }
            }
        }
    }
    corner_fills
}

fn finalize_polyline_geometry(
    vertices: &[PolyVertexOcs],
    closed: bool,
    constant_width: f64,
    extrusion: [f64; 3],
    is_3d_wcs: bool,
    wide_as_surfaces: bool,
    scale: f64,
) -> Result<ImportedGeometry, &'static str> {
    if vertices.len() < 2 {
        return Err("polyline requires at least 2 vertices");
    }
    let (x_axis, y_axis, normal) = if is_3d_wcs {
        ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0])
    } else {
        ocs_axes(extrusion).ok_or("polyline extrusion vector is degenerate")?
    };

    let seg_count = if closed {
        vertices.len()
    } else {
        vertices.len() - 1
    };

    let uses_variable_widths = vertices
        .iter()
        .any(|v| v.start_width.is_some() || v.end_width.is_some());

    let mut has_bulge = false;
    let mut has_width = false;
    for v in vertices.iter().take(seg_count) {
        if v.bulge.abs() > GEOM_EPS {
            has_bulge = true;
        }
        let (sw, ew) = if uses_variable_widths {
            (v.start_width.unwrap_or(0.0), v.end_width.unwrap_or(0.0))
        } else {
            (constant_width, constant_width)
        };
        if sw > GEOM_EPS || ew > GEOM_EPS {
            has_width = true;
        }
    }

    if wide_as_surfaces && has_width && !is_3d_wcs {
        let mut ribbon_segments = Vec::with_capacity(seg_count);
        for i in 0..seg_count {
            let v0 = vertices[i];
            let v1 = vertices[(i + 1) % vertices.len()];
            let (raw_sw, raw_ew) = if uses_variable_widths {
                (v0.start_width.unwrap_or(0.0), v0.end_width.unwrap_or(0.0))
            } else {
                (constant_width, constant_width)
            };
            let sw = raw_sw.max(0.0) * scale;
            let ew = raw_ew.max(0.0) * scale;
            if !sw.is_finite() || !ew.is_finite() {
                return Err("polyline width overflows scale");
            }
            let centerline = if v0.bulge.abs() > GEOM_EPS {
                bulge_segment_arc(v0.point, v1.point, v0.bulge, x_axis, y_axis, normal, scale)?
            } else {
                PolycurveSegment::Line {
                    start: ocs_point_to_wcs(v0.point, x_axis, y_axis, normal, scale)
                        .ok_or("polyline vertex overflows scale")?,
                    end: ocs_point_to_wcs(v1.point, x_axis, y_axis, normal, scale)
                        .ok_or("polyline vertex overflows scale")?,
                }
            };
            let (n0, n1) = match &centerline {
                PolycurveSegment::Arc(arc) => {
                    let sign = if v0.bulge >= 0.0 { -1.0 } else { 1.0 };
                    let radial_ocs = |pt: [f64; 3]| -> (f64, f64) {
                        let d = [
                            (pt[0] - arc.center[0]) * sign,
                            (pt[1] - arc.center[1]) * sign,
                            (pt[2] - arc.center[2]) * sign,
                        ];
                        let rx = d[0] * arc.x_axis[0] + d[1] * arc.x_axis[1] + d[2] * arc.x_axis[2];
                        let ry = d[0] * arc.y_axis[0] + d[1] * arc.y_axis[1] + d[2] * arc.y_axis[2];
                        let len = rx.dhypot(ry);
                        if len > GEOM_EPS {
                            (rx / len, ry / len)
                        } else {
                            (0.0, 1.0)
                        }
                    };
                    (radial_ocs(arc.start_point), radial_ocs(arc.end_point))
                }
                PolycurveSegment::Line { .. } => {
                    let dx = v1.point[0] - v0.point[0];
                    let dy = v1.point[1] - v0.point[1];
                    let len = dx.dhypot(dy);
                    let n = if len > GEOM_EPS {
                        (-dy / len, dx / len)
                    } else {
                        (0.0, 1.0)
                    };
                    (n, n)
                }
            };
            let left0_ocs = [
                v0.point[0] + 0.5 * (sw / scale) * n0.0,
                v0.point[1] + 0.5 * (sw / scale) * n0.1,
                v0.point[2],
            ];
            let right0_ocs = [
                v0.point[0] - 0.5 * (sw / scale) * n0.0,
                v0.point[1] - 0.5 * (sw / scale) * n0.1,
                v0.point[2],
            ];
            let left1_ocs = [
                v1.point[0] + 0.5 * (ew / scale) * n1.0,
                v1.point[1] + 0.5 * (ew / scale) * n1.1,
                v1.point[2],
            ];
            let right1_ocs = [
                v1.point[0] - 0.5 * (ew / scale) * n1.0,
                v1.point[1] - 0.5 * (ew / scale) * n1.1,
                v1.point[2],
            ];
            ribbon_segments.push(RibbonSegment {
                centerline,
                start_width: sw,
                end_width: ew,
                left_start: ocs_point_to_wcs(left0_ocs, x_axis, y_axis, normal, scale)
                    .ok_or("ribbon edge overflows scale")?,
                left_end: ocs_point_to_wcs(left1_ocs, x_axis, y_axis, normal, scale)
                    .ok_or("ribbon edge overflows scale")?,
                right_start: ocs_point_to_wcs(right0_ocs, x_axis, y_axis, normal, scale)
                    .ok_or("ribbon edge overflows scale")?,
                right_end: ocs_point_to_wcs(right1_ocs, x_axis, y_axis, normal, scale)
                    .ok_or("ribbon edge overflows scale")?,
            });
        }
        let corner_fills = miter_join_ribbon_segments(&mut ribbon_segments, closed, normal);
        return Ok(ImportedGeometry::PlanarSurface(WidePolylineSurface {
            normal,
            closed,
            segments: ribbon_segments,
            corner_fills,
        }));
    }

    if has_bulge && !is_3d_wcs {
        let mut segments = Vec::with_capacity(seg_count);
        for i in 0..seg_count {
            let v0 = vertices[i];
            let v1 = vertices[(i + 1) % vertices.len()];
            segments.push(bulge_segment_arc(
                v0.point, v1.point, v0.bulge, x_axis, y_axis, normal, scale,
            )?);
        }
        return Ok(ImportedGeometry::Polycurve { segments, closed });
    }

    let mut points = Vec::with_capacity(vertices.len());
    for v in vertices {
        let wcs = if is_3d_wcs {
            scale_point(v.point, scale)
        } else {
            ocs_point_to_wcs(v.point, x_axis, y_axis, normal, scale)
        }
        .ok_or("polyline vertex overflows scale")?;
        points.push(wcs);
    }
    Ok(ImportedGeometry::Polyline { points, closed })
}

fn parse_lwpolyline_entity(
    pairs: &[Pair<'_>],
    extrusion: [f64; 3],
    wide_as_surfaces: bool,
    scale: f64,
) -> Result<ImportedGeometry, &'static str> {
    let mut closed = false;
    let mut elevation = 0.0f64;
    let mut constant_width = 0.0f64;
    let mut vertices: Vec<PolyVertexOcs> = Vec::new();
    let mut cur: Option<PolyVertexOcs> = None;
    let mut cur_has_y = false;

    for &p in pairs {
        match p.code {
            38 => elevation = parse_f64(p.value).ok_or("invalid LWPOLYLINE elevation")?,
            43 => {
                constant_width = parse_f64(p.value).ok_or("invalid LWPOLYLINE constant width")?;
                if constant_width < 0.0 {
                    return Err("LWPOLYLINE constant width cannot be negative");
                }
            }
            70 => {
                let flags = parse_i32(p.value).ok_or("invalid LWPOLYLINE flags")?;
                closed = (flags & 1) != 0;
            }
            10 => {
                if let Some(prev) = cur.take() {
                    if !cur_has_y {
                        return Err("LWPOLYLINE vertex missing Y coordinate");
                    }
                    if vertices.len() >= MAX_VERTICES_PER_ENTITY {
                        return Err("LWPOLYLINE exceeds vertex limit");
                    }
                    vertices.push(prev);
                }
                let x = parse_f64(p.value).ok_or("invalid LWPOLYLINE vertex X")?;
                cur = Some(PolyVertexOcs {
                    point: [x, 0.0, 0.0],
                    bulge: 0.0,
                    start_width: None,
                    end_width: None,
                });
                cur_has_y = false;
            }
            20 => {
                let y = parse_f64(p.value).ok_or("invalid LWPOLYLINE vertex Y")?;
                let Some(v) = cur.as_mut() else {
                    return Err("LWPOLYLINE vertex Y without preceding X");
                };
                v.point[1] = y;
                cur_has_y = true;
            }
            40 => {
                let w = parse_f64(p.value).ok_or("invalid LWPOLYLINE start width")?;
                if w < 0.0 {
                    return Err("LWPOLYLINE vertex width cannot be negative");
                }
                if let Some(v) = cur.as_mut() {
                    v.start_width = Some(w);
                }
            }
            41 => {
                let w = parse_f64(p.value).ok_or("invalid LWPOLYLINE end width")?;
                if w < 0.0 {
                    return Err("LWPOLYLINE vertex width cannot be negative");
                }
                if let Some(v) = cur.as_mut() {
                    v.end_width = Some(w);
                }
            }
            42 => {
                let b = parse_f64(p.value).ok_or("invalid LWPOLYLINE bulge")?;
                if let Some(v) = cur.as_mut() {
                    v.bulge = b;
                }
            }
            _ => {}
        }
    }
    if let Some(last) = cur.take() {
        if !cur_has_y {
            return Err("LWPOLYLINE vertex missing Y coordinate");
        }
        if vertices.len() >= MAX_VERTICES_PER_ENTITY {
            return Err("LWPOLYLINE exceeds vertex limit");
        }
        vertices.push(last);
    }
    for v in &mut vertices {
        v.point[2] = elevation;
    }
    finalize_polyline_geometry(
        &vertices,
        closed,
        constant_width,
        extrusion,
        false,
        wide_as_surfaces,
        scale,
    )
}

fn parse_spline_entity(pairs: &[Pair<'_>], scale: f64) -> Result<ImportedGeometry, &'static str> {
    let mut flags = 0i32;
    let mut degree: Option<i32> = None;
    let mut declared_knots: Option<usize> = None;
    let mut declared_cps: Option<usize> = None;
    let mut knots = Vec::new();
    let mut weights = Vec::new();
    let mut cps = Vec::new();
    let mut cur_cp: Option<[f64; 3]> = None;
    let mut cur_has_y = false;

    for &p in pairs {
        match p.code {
            70 => flags = parse_i32(p.value).ok_or("invalid SPLINE flags")?,
            71 => degree = Some(parse_i32(p.value).ok_or("invalid SPLINE degree")?),
            72 => {
                let k = parse_i32(p.value).ok_or("invalid SPLINE knot count")?;
                declared_knots =
                    Some(usize::try_from(k).map_err(|_| "negative SPLINE knot count")?);
            }
            73 => {
                let c = parse_i32(p.value).ok_or("invalid SPLINE control point count")?;
                declared_cps =
                    Some(usize::try_from(c).map_err(|_| "negative SPLINE control point count")?);
            }
            40 => knots.push(parse_f64(p.value).ok_or("invalid SPLINE knot")?),
            41 => weights.push(parse_f64(p.value).ok_or("invalid SPLINE weight")?),
            10 => {
                if let Some(prev) = cur_cp.take() {
                    if !cur_has_y {
                        return Err("SPLINE control point missing Y coordinate");
                    }
                    if cps.len() >= MAX_VERTICES_PER_ENTITY {
                        return Err("SPLINE exceeds control point limit");
                    }
                    cps.push(prev);
                }
                let x = parse_f64(p.value).ok_or("invalid SPLINE control point X")?;
                cur_cp = Some([x, 0.0, 0.0]);
                cur_has_y = false;
            }
            20 => {
                let y = parse_f64(p.value).ok_or("invalid SPLINE control point Y")?;
                let Some(cp) = cur_cp.as_mut() else {
                    return Err("SPLINE control point Y without preceding X");
                };
                cp[1] = y;
                cur_has_y = true;
            }
            30 => {
                let z = parse_f64(p.value).ok_or("invalid SPLINE control point Z")?;
                let Some(cp) = cur_cp.as_mut() else {
                    return Err("SPLINE control point Z without preceding X");
                };
                cp[2] = z;
            }
            _ => {}
        }
    }
    if let Some(last) = cur_cp.take() {
        if !cur_has_y {
            return Err("SPLINE control point missing Y coordinate");
        }
        if cps.len() >= MAX_VERTICES_PER_ENTITY {
            return Err("SPLINE exceeds control point limit");
        }
        cps.push(last);
    }

    let deg_i32 = degree.ok_or("SPLINE missing degree (group 71)")?;
    if !(1..=11).contains(&deg_i32) {
        return Err("SPLINE degree out of supported range 1..=11");
    }
    let deg = deg_i32 as usize;
    let cp_count = declared_cps.unwrap_or(cps.len());
    let knot_count = declared_knots.unwrap_or(knots.len());
    if cp_count != cps.len() || knot_count != knots.len() {
        return Err("SPLINE declared counts do not match actual knots/control points");
    }
    if cp_count <= deg || knot_count != cp_count + deg + 1 {
        return Err("SPLINE knot/control-point arity is invalid for degree");
    }
    if knots.windows(2).any(|w| w[0] > w[1]) {
        return Err("SPLINE knots must be non-decreasing");
    }
    if knots[deg] >= knots[cp_count] {
        return Err("SPLINE knot parameter interval is empty");
    }
    if !weights.is_empty() {
        if weights.len() != cp_count {
            return Err("SPLINE weight count must match control point count");
        }
        if weights.iter().any(|&w| w <= 0.0) {
            return Err("SPLINE weights must be strictly positive");
        }
    }

    let mut scaled_cps = Vec::with_capacity(cps.len());
    for cp in cps {
        scaled_cps.push(scale_point(cp, scale).ok_or("SPLINE control point overflows scale")?);
    }
    let rational = ((flags & 4) != 0) && !weights.is_empty();
    let closed = (flags & 1) != 0;
    Ok(ImportedGeometry::NurbsCurve(NurbsCurveData {
        degree: deg,
        rational,
        closed,
        knots,
        control_points: scaled_cps,
        weights,
    }))
}

fn points_nearly_equal(a: [f64; 3], b: [f64; 3]) -> bool {
    (a[0] - b[0]).abs() <= GEOM_EPS
        && (a[1] - b[1]).abs() <= GEOM_EPS
        && (a[2] - b[2]).abs() <= GEOM_EPS
}

fn parse_3dface_entity(pairs: &[Pair<'_>], scale: f64) -> Result<ImportedGeometry, &'static str> {
    let mut pts = [[0.0f64; 3]; 4];
    let mut has_xy = [(false, false); 4];
    let mut has_z3 = false;
    for &p in pairs {
        match p.code {
            10..=13 => {
                let idx = (p.code - 10) as usize;
                pts[idx][0] = parse_f64(p.value).ok_or("invalid 3DFACE X")?;
                has_xy[idx].0 = true;
            }
            20..=23 => {
                let idx = (p.code - 20) as usize;
                pts[idx][1] = parse_f64(p.value).ok_or("invalid 3DFACE Y")?;
                has_xy[idx].1 = true;
            }
            30..=33 => {
                let idx = (p.code - 30) as usize;
                pts[idx][2] = parse_f64(p.value).ok_or("invalid 3DFACE Z")?;
                if idx == 3 {
                    has_z3 = true;
                }
            }
            _ => {}
        }
    }
    if !(has_xy[0].0 && has_xy[0].1 && has_xy[1].0 && has_xy[1].1 && has_xy[2].0 && has_xy[2].1) {
        return Err("3DFACE requires at least 3 corner points");
    }
    if (has_xy[3].0 ^ has_xy[3].1) || (has_z3 && !(has_xy[3].0 && has_xy[3].1)) {
        return Err("3DFACE has incomplete 4th corner coordinates");
    }
    let p0 = scale_point(pts[0], scale).ok_or("3DFACE point 0 overflows scale")?;
    let p1 = scale_point(pts[1], scale).ok_or("3DFACE point 1 overflows scale")?;
    let p2 = scale_point(pts[2], scale).ok_or("3DFACE point 2 overflows scale")?;
    let has_fourth = has_xy[3].0 && has_xy[3].1;
    if has_fourth {
        let p3 = scale_point(pts[3], scale).ok_or("3DFACE point 3 overflows scale")?;
        if !points_nearly_equal(p2, p3) {
            return Ok(ImportedGeometry::Mesh(MeshData {
                vertices: vec![p0, p1, p2, p3],
                faces: vec![MeshFace::Quad([0, 1, 2, 3])],
            }));
        }
    }
    Ok(ImportedGeometry::Mesh(MeshData {
        vertices: vec![p0, p1, p2],
        faces: vec![MeshFace::Tri([0, 1, 2])],
    }))
}

type PolylineParseOutcome = Result<(EntityCommon, ImportedGeometry), (EntityCommon, &'static str)>;

fn parse_polyline_entity(
    pairs: &[Pair<'_>],
    start: usize,
    hi: usize,
    ignore_thickness: bool,
    wide_as_surfaces: bool,
    scale: f64,
    enc: TextEncoding,
) -> (PolylineParseOutcome, usize) {
    let header_end = next_code0(pairs, start + 1, hi);
    let common = match parse_common(&pairs[start + 1..header_end], ignore_thickness, scale, enc) {
        Ok(c) => c,
        Err(err) => {
            let mut cur = header_end;
            while cur < hi && !(pairs[cur].code == 0 && pairs[cur].value.trim_ascii() == b"SEQEND")
            {
                if pairs[cur].code == 0 && pairs[cur].value.trim_ascii() == b"VERTEX" {
                    cur = next_code0(pairs, cur + 1, hi);
                } else {
                    break;
                }
            }
            if cur < hi && pairs[cur].code == 0 && pairs[cur].value.trim_ascii() == b"SEQEND" {
                cur += 1;
            }
            return (Err((EntityCommon::default(), err)), cur);
        }
    };

    let mut flags = 0i32;
    let mut header_elevation = 0.0f64;
    let mut default_sw = 0.0f64;
    let mut default_ew = 0.0f64;
    let mut mesh_m = 0usize;
    let mut mesh_n = 0usize;
    for &p in &pairs[start + 1..header_end] {
        match p.code {
            30 => match parse_f64(p.value) {
                Some(z) => header_elevation = z,
                None => {
                    let cur = skip_polyline_children(pairs, header_end, hi);
                    return (Err((common, "invalid POLYLINE header elevation")), cur);
                }
            },
            40 => match parse_f64(p.value) {
                Some(w) if w >= 0.0 => default_sw = w,
                _ => {
                    let cur = skip_polyline_children(pairs, header_end, hi);
                    return (Err((common, "invalid POLYLINE default start width")), cur);
                }
            },
            41 => match parse_f64(p.value) {
                Some(w) if w >= 0.0 => default_ew = w,
                _ => {
                    let cur = skip_polyline_children(pairs, header_end, hi);
                    return (Err((common, "invalid POLYLINE default end width")), cur);
                }
            },
            70 => match parse_i32(p.value) {
                Some(f) => flags = f,
                None => {
                    let cur = skip_polyline_children(pairs, header_end, hi);
                    return (Err((common, "invalid POLYLINE flags")), cur);
                }
            },
            71 => {
                if let Some(m) = parse_i32(p.value).and_then(|v| usize::try_from(v).ok()) {
                    mesh_m = m;
                }
            }
            72 => {
                if let Some(n) = parse_i32(p.value).and_then(|v| usize::try_from(v).ok()) {
                    mesh_n = n;
                }
            }
            _ => {}
        }
    }

    let is_polyface = (flags & 64) != 0;
    let is_polygon_mesh = (flags & 16) != 0;
    let is_3d_polyline = (flags & 8) != 0;
    let closed = (flags & 1) != 0;

    let mut cur = header_end;
    let mut saw_seqend = false;
    let mut polyface_verts: Vec<[f64; 3]> = Vec::new();
    let mut polyface_faces: Vec<[i32; 4]> = Vec::new();
    let mut curve_verts: Vec<PolyVertexOcs> = Vec::new();
    let mut vertex_error: Option<&'static str> = None;

    while cur < hi {
        if pairs[cur].code != 0 {
            cur += 1;
            continue;
        }
        let kind = pairs[cur].value.trim_ascii();
        if kind == b"SEQEND" {
            saw_seqend = true;
            cur = next_code0(pairs, cur + 1, hi);
            break;
        }
        if kind != b"VERTEX" {
            break;
        }
        let vend = next_code0(pairs, cur + 1, hi);
        if vertex_error.is_none() {
            let mut vflags = 0i32;
            let mut pt = [0.0f64; 3];
            let mut has_x = false;
            let mut has_y = false;
            let mut has_z = false;
            let mut bulge = 0.0f64;
            let mut sw: Option<f64> = None;
            let mut ew: Option<f64> = None;
            let mut face_idx = [0i32; 4];
            for &p in &pairs[cur + 1..vend] {
                match p.code {
                    10 => match parse_f64(p.value) {
                        Some(v) => {
                            pt[0] = v;
                            has_x = true;
                        }
                        None => {
                            vertex_error = Some("invalid VERTEX X");
                            break;
                        }
                    },
                    20 => match parse_f64(p.value) {
                        Some(v) => {
                            pt[1] = v;
                            has_y = true;
                        }
                        None => {
                            vertex_error = Some("invalid VERTEX Y");
                            break;
                        }
                    },
                    30 => match parse_f64(p.value) {
                        Some(v) => {
                            pt[2] = v;
                            has_z = true;
                        }
                        None => {
                            vertex_error = Some("invalid VERTEX Z");
                            break;
                        }
                    },
                    40 => match parse_f64(p.value) {
                        Some(w) if w >= 0.0 => sw = Some(w),
                        _ => {
                            vertex_error = Some("invalid VERTEX start width");
                            break;
                        }
                    },
                    41 => match parse_f64(p.value) {
                        Some(w) if w >= 0.0 => ew = Some(w),
                        _ => {
                            vertex_error = Some("invalid VERTEX end width");
                            break;
                        }
                    },
                    42 => match parse_f64(p.value) {
                        Some(b) => bulge = b,
                        None => {
                            vertex_error = Some("invalid VERTEX bulge");
                            break;
                        }
                    },
                    70 => match parse_i32(p.value) {
                        Some(f) => vflags = f,
                        None => {
                            vertex_error = Some("invalid VERTEX flags");
                            break;
                        }
                    },
                    71..=74 => {
                        let slot = (p.code - 71) as usize;
                        match parse_i32(p.value) {
                            Some(idx) => face_idx[slot] = idx,
                            None => {
                                vertex_error = Some("invalid polyface VERTEX face index");
                                break;
                            }
                        }
                    }
                    _ => {}
                }
            }
            if vertex_error.is_none() {
                if is_polyface {
                    if (vflags & 192) == 192 {
                        if !has_x || !has_y {
                            vertex_error = Some("polyface VERTEX missing X or Y coordinate");
                        } else if polyface_verts.len() >= MAX_VERTICES_PER_ENTITY {
                            vertex_error = Some("polyface mesh exceeds vertex limit");
                        } else if let Some(scaled) = scale_point(pt, scale) {
                            polyface_verts.push(scaled);
                        } else {
                            vertex_error = Some("polyface vertex overflows scale");
                        }
                    } else if (vflags & 128) != 0 {
                        if polyface_faces.len() >= MAX_VERTICES_PER_ENTITY {
                            vertex_error = Some("polyface mesh exceeds face limit");
                        } else {
                            polyface_faces.push(face_idx);
                        }
                    }
                } else if !has_x || !has_y {
                    vertex_error = Some("POLYLINE VERTEX missing X or Y coordinate");
                } else if curve_verts.len() >= MAX_VERTICES_PER_ENTITY {
                    vertex_error = Some("POLYLINE exceeds vertex limit");
                } else {
                    if !is_3d_polyline && !is_polygon_mesh && (!has_z || pt[2].abs() <= GEOM_EPS) {
                        pt[2] = header_elevation;
                    }
                    curve_verts.push(PolyVertexOcs {
                        point: pt,
                        bulge,
                        start_width: sw.or((default_sw > GEOM_EPS).then_some(default_sw)),
                        end_width: ew.or((default_ew > GEOM_EPS).then_some(default_ew)),
                    });
                }
            }
        }
        cur = vend;
    }

    if !saw_seqend {
        return (Err((common, "POLYLINE missing SEQEND")), cur);
    }
    if let Some(err) = vertex_error {
        return (Err((common, err)), cur);
    }

    if is_polyface {
        if polyface_verts.len() < 3 || polyface_faces.is_empty() {
            return (
                Err((common, "polyface POLYLINE requires vertices and faces")),
                cur,
            );
        }
        let mut faces = Vec::with_capacity(polyface_faces.len());
        for raw in polyface_faces {
            let mut mapped = [0usize; 4];
            let mut count = 0usize;
            for &idx in &raw {
                if idx == 0 {
                    break;
                }
                let abs_idx = usize::try_from(idx.unsigned_abs()).unwrap_or(0);
                if abs_idx == 0 || abs_idx > polyface_verts.len() {
                    return (Err((common, "polyface index out of vertex bounds")), cur);
                }
                mapped[count] = abs_idx - 1;
                count += 1;
            }
            match count {
                3 => faces.push(MeshFace::Tri([mapped[0], mapped[1], mapped[2]])),
                4 => faces.push(MeshFace::Quad(mapped)),
                _ => {
                    return (
                        Err((common, "polyface face requires 3 or 4 vertex indices")),
                        cur,
                    )
                }
            }
        }
        return (
            Ok((
                common,
                ImportedGeometry::Mesh(MeshData {
                    vertices: polyface_verts,
                    faces,
                }),
            )),
            cur,
        );
    }

    if is_polygon_mesh {
        if mesh_m < 2 || mesh_n < 2 || curve_verts.len() != mesh_m.saturating_mul(mesh_n) {
            return (
                Err((
                    common,
                    "polygon mesh vertex count does not match M x N grid",
                )),
                cur,
            );
        }
        let mut vertices = Vec::with_capacity(curve_verts.len());
        for v in &curve_verts {
            let Some(p) = scale_point(v.point, scale) else {
                return (Err((common, "polygon mesh vertex overflows scale")), cur);
            };
            vertices.push(p);
        }
        let m_closed = (flags & 1) != 0;
        let n_closed = (flags & 32) != 0;
        let m_quads = if m_closed { mesh_m } else { mesh_m - 1 };
        let n_quads = if n_closed { mesh_n } else { mesh_n - 1 };
        let mut faces = Vec::with_capacity(m_quads * n_quads);
        for i in 0..m_quads {
            let i_next = (i + 1) % mesh_m;
            for j in 0..n_quads {
                let j_next = (j + 1) % mesh_n;
                faces.push(MeshFace::Quad([
                    i * mesh_n + j,
                    i_next * mesh_n + j,
                    i_next * mesh_n + j_next,
                    i * mesh_n + j_next,
                ]));
            }
        }
        return (
            Ok((common, ImportedGeometry::Mesh(MeshData { vertices, faces }))),
            cur,
        );
    }

    let geom = finalize_polyline_geometry(
        &curve_verts,
        closed,
        0.0,
        common.extrusion,
        is_3d_polyline,
        wide_as_surfaces,
        scale,
    );
    match geom {
        Ok(g) => (Ok((common, g)), cur),
        Err(e) => (Err((common, e)), cur),
    }
}

fn skip_polyline_children(pairs: &[Pair<'_>], mut cur: usize, hi: usize) -> usize {
    while cur < hi {
        if pairs[cur].code != 0 {
            cur += 1;
            continue;
        }
        let kind = pairs[cur].value.trim_ascii();
        if kind == b"SEQEND" {
            return next_code0(pairs, cur + 1, hi);
        }
        if kind != b"VERTEX" {
            return cur;
        }
        cur = next_code0(pairs, cur + 1, hi);
    }
    cur
}

struct RawLayer {
    name: String,
    aci: i32,
    true_color: Option<[u8; 3]>,
    linetype: String,
    frozen: bool,
    locked: bool,
    is_off: bool,
}

struct RawLinetype {
    name: String,
    description: String,
    total_pattern_length: f64,
    dashes: Vec<f64>,
}

/// Import an ASCII DXF byte stream according to `options`.
pub fn import_dxf(
    data: &[u8],
    options: &DxfImportOptions,
) -> Result<DxfImportResult, DxfImportError> {
    if data.len() > MAX_INPUT_BYTES {
        return Err(DxfImportError::InputTooLarge);
    }
    if data.starts_with(BINARY_DXF_SENTINEL) {
        return Err(DxfImportError::BinaryDxfUnsupported);
    }

    let lines = split_dxf_lines(data)?;
    if !lines.len().is_multiple_of(2) {
        return Err(DxfImportError::TruncatedStream);
    }

    let mut pairs = Vec::with_capacity(lines.len() / 2);
    for chunk in lines.chunks_exact(2) {
        let code = parse_i32(chunk[0])
            .ok_or_else(|| DxfImportError::InvalidGroupCode(decode_text(chunk[0])))?;
        pairs.push(Pair {
            code,
            value: chunk[1],
        });
    }
    let sections = parse_dxf_sections(&pairs)?;

    // 1. HEADER
    let mut acad_version: Option<String> = None;
    let mut dwg_codepage: Option<String> = None;
    let mut header_insunits: Option<i32> = None;
    let mut insunits_malformed = false;
    let mut header_measurement: Option<i32> = None;
    if let Some((h_lo, h_hi)) = sections.header {
        let mut i = h_lo;
        while i + 1 < h_hi {
            if pairs[i].code == 9 {
                let var = pairs[i].value.trim_ascii();
                if var == b"$ACADVER" && pairs[i + 1].code == 1 {
                    let ver = decode_text(pairs[i + 1].value).trim().to_owned();
                    let bytes = ver.as_bytes();
                    if bytes.len() != 6
                        || !bytes.starts_with(b"AC")
                        || !bytes[2..].iter().all(u8::is_ascii_digit)
                    {
                        return Err(DxfImportError::InvalidAcadVersion(ver));
                    }
                    acad_version = Some(ver);
                } else if var == b"$DWGCODEPAGE" && pairs[i + 1].code == 3 {
                    let cp = decode_text(pairs[i + 1].value).trim().to_owned();
                    if !cp.is_empty() {
                        dwg_codepage = Some(cp);
                    }
                } else if var == b"$INSUNITS" && pairs[i + 1].code == 70 {
                    match parse_i32(pairs[i + 1].value) {
                        Some(code) => header_insunits = Some(code),
                        None => insunits_malformed = true,
                    }
                } else if var == b"$MEASUREMENT" && pairs[i + 1].code == 70 {
                    if let Some(m) = parse_i32(pairs[i + 1].value) {
                        header_measurement = Some(m);
                    }
                }
            }
            i += 1;
        }
    }

    let text_enc = {
        let is_pre_2007 = acad_version
            .as_deref()
            .and_then(|v| v.strip_prefix("AC"))
            .and_then(|digits| digits.parse::<u32>().ok())
            .is_some_and(|n| n < 1021);
        let is_cp1252 = dwg_codepage
            .as_deref()
            .is_some_and(|cp| cp.eq_ignore_ascii_case("ANSI_1252"));
        if is_pre_2007 || is_cp1252 {
            TextEncoding::Windows1252
        } else {
            TextEncoding::Utf8
        }
    };

    let source_units = match options.file_units {
        Some(u) => Some(u),
        None => {
            if insunits_malformed {
                return Err(DxfImportError::InvalidUnitScale);
            }
            match header_insunits {
                Some(code) => match DxfUnit::from_insunits(code) {
                    Some(u) => Some(u),
                    None => return Err(DxfImportError::UnsupportedInsunits(code)),
                },
                None => None,
            }
        }
    };
    let unit_scale = compute_unit_scale(source_units, options.doc_units)?;

    let mut bad_objects: Vec<BadObjectDiagnostic> = Vec::new();

    // 2. TABLES (LAYER, LTYPE, UCS)
    let mut raw_layers: Vec<RawLayer> = Vec::new();
    let mut raw_linetypes: Vec<RawLinetype> = Vec::new();
    let mut cplanes: Vec<ImportedCPlane> = Vec::new();

    if let Some((t_lo, t_hi)) = sections.tables {
        let mut i = t_lo;
        while i < t_hi {
            if pairs[i].code != 0 {
                i += 1;
                continue;
            }
            let kind = pairs[i].value.trim_ascii();
            let j = next_code0(&pairs, i + 1, t_hi);
            match kind {
                b"LAYER" => {
                    if raw_layers.len() >= MAX_TABLES_ENTRIES {
                        return Err(DxfImportError::LimitExceeded("LAYER table limit"));
                    }
                    let mut name: Option<String> = None;
                    let mut aci = 7i32;
                    let mut true_color = None;
                    let mut linetype = "Continuous".to_owned();
                    let mut flags = 0i32;
                    for &p in &pairs[i + 1..j] {
                        match p.code {
                            2 => {
                                let n = decode_text_with(p.value, text_enc).trim().to_owned();
                                if !n.is_empty() {
                                    name = Some(n);
                                }
                            }
                            6 => {
                                let lt = decode_text_with(p.value, text_enc).trim().to_owned();
                                if !lt.is_empty() {
                                    linetype = lt;
                                }
                            }
                            62 => {
                                if let Some(c) = parse_i32(p.value) {
                                    aci = c;
                                }
                            }
                            420 => {
                                true_color = parse_i32(p.value).and_then(unpack_true_color);
                            }
                            70 => {
                                if let Some(f) = parse_i32(p.value) {
                                    flags = f;
                                }
                            }
                            _ => {}
                        }
                    }
                    if let Some(name) = name {
                        raw_layers.push(RawLayer {
                            name,
                            aci,
                            true_color,
                            linetype,
                            frozen: (flags & 1) != 0,
                            locked: (flags & 4) != 0,
                            is_off: aci < 0,
                        });
                    }
                }
                b"LTYPE" => {
                    if raw_linetypes.len() >= MAX_TABLES_ENTRIES {
                        return Err(DxfImportError::LimitExceeded("LTYPE table limit"));
                    }
                    let mut name: Option<String> = None;
                    let mut description = String::new();
                    let mut total_len = 0.0f64;
                    let mut dashes = Vec::new();
                    let mut ltype_err: Option<&'static str> = None;
                    for &p in &pairs[i + 1..j] {
                        match p.code {
                            2 => {
                                let n = decode_text_with(p.value, text_enc).trim().to_owned();
                                if !n.is_empty() {
                                    name = Some(n);
                                }
                            }
                            3 => {
                                description = decode_text_with(p.value, text_enc).trim().to_owned()
                            }
                            40 => match parse_f64(p.value) {
                                Some(len) => {
                                    let scaled = len * unit_scale;
                                    if !scaled.is_finite() || scaled < 0.0 {
                                        ltype_err = Some("scaled LTYPE pattern length is invalid");
                                    } else {
                                        total_len = scaled;
                                    }
                                }
                                None => ltype_err = Some("invalid LTYPE pattern length"),
                            },
                            49 => match parse_f64(p.value) {
                                Some(d) => {
                                    let scaled = d * unit_scale;
                                    if !scaled.is_finite() {
                                        ltype_err = Some("scaled LTYPE dash length overflows");
                                    } else {
                                        dashes.push(scaled);
                                    }
                                }
                                None => ltype_err = Some("invalid LTYPE dash length"),
                            },
                            _ => {}
                        }
                    }
                    if let Some(name) = name {
                        if let Some(reason) = ltype_err {
                            bad_objects.push(BadObjectDiagnostic {
                                record_kind: "LTYPE".to_owned(),
                                entity_index: None,
                                handle: None,
                                layer: None,
                                reason: reason.to_owned(),
                                detail: options
                                    .verbose_bad_object_report
                                    .then(|| format!("LTYPE '{name}' rejected: {reason}")),
                            });
                        } else {
                            raw_linetypes.push(RawLinetype {
                                name,
                                description,
                                total_pattern_length: total_len,
                                dashes,
                            });
                        }
                    }
                }
                b"UCS" => {
                    if cplanes.len() >= MAX_TABLES_ENTRIES {
                        return Err(DxfImportError::LimitExceeded("UCS table limit"));
                    }
                    let mut name: Option<String> = None;
                    let mut origin = [0.0f64; 3];
                    let mut x_axis = [1.0f64, 0.0, 0.0];
                    let mut y_axis = [0.0f64, 1.0, 0.0];
                    let mut parse_err: Option<&str> = None;
                    for &p in &pairs[i + 1..j] {
                        match p.code {
                            2 => {
                                let n = decode_text_with(p.value, text_enc).trim().to_owned();
                                if !n.is_empty() {
                                    name = Some(n);
                                }
                            }
                            10 => match parse_f64(p.value) {
                                Some(v) => origin[0] = v,
                                None => parse_err = Some("invalid UCS origin X"),
                            },
                            20 => match parse_f64(p.value) {
                                Some(v) => origin[1] = v,
                                None => parse_err = Some("invalid UCS origin Y"),
                            },
                            30 => match parse_f64(p.value) {
                                Some(v) => origin[2] = v,
                                None => parse_err = Some("invalid UCS origin Z"),
                            },
                            11 => match parse_f64(p.value) {
                                Some(v) => x_axis[0] = v,
                                None => parse_err = Some("invalid UCS X-axis X"),
                            },
                            21 => match parse_f64(p.value) {
                                Some(v) => x_axis[1] = v,
                                None => parse_err = Some("invalid UCS X-axis Y"),
                            },
                            31 => match parse_f64(p.value) {
                                Some(v) => x_axis[2] = v,
                                None => parse_err = Some("invalid UCS X-axis Z"),
                            },
                            12 => match parse_f64(p.value) {
                                Some(v) => y_axis[0] = v,
                                None => parse_err = Some("invalid UCS Y-axis X"),
                            },
                            22 => match parse_f64(p.value) {
                                Some(v) => y_axis[1] = v,
                                None => parse_err = Some("invalid UCS Y-axis Y"),
                            },
                            32 => match parse_f64(p.value) {
                                Some(v) => y_axis[2] = v,
                                None => parse_err = Some("invalid UCS Y-axis Z"),
                            },
                            _ => {}
                        }
                    }
                    if let Some(name) = name {
                        let frame_res = if let Some(err) = parse_err {
                            Err(err)
                        } else if let Some(scaled_origin) = scale_point(origin, unit_scale) {
                            match frame_init(scaled_origin, x_axis, y_axis) {
                                Ok(packed) => {
                                    let vo = [packed[0], packed[1], packed[2]];
                                    let vx = [packed[3], packed[4], packed[5]];
                                    let vy = [packed[6], packed[7], packed[8]];
                                    let vz = cross(vx, vy).unwrap_or([0.0, 0.0, 1.0]);
                                    Ok(ImportedCPlaneFrame {
                                        origin: vo,
                                        x_axis: vx,
                                        y_axis: vy,
                                        z_axis: vz,
                                    })
                                }
                                Err(_) => Err("UCS axes are degenerate or not perpendicular"),
                            }
                        } else {
                            Err("UCS origin overflows model scale")
                        };
                        match frame_res {
                            Ok(frame) => cplanes.push(ImportedCPlane { name, frame }),
                            Err(reason) => bad_objects.push(BadObjectDiagnostic {
                                record_kind: "UCS".to_owned(),
                                entity_index: None,
                                handle: None,
                                layer: None,
                                reason: reason.to_owned(),
                                detail: options
                                    .verbose_bad_object_report
                                    .then(|| format!("UCS '{name}' rejected: {reason}")),
                            }),
                        }
                    }
                }
                _ => {}
            }
            i = j;
        }
    }

    // Build initial layer color lookup for resolving ByLayer entity colors.
    let mut layer_color_map: HashMap<String, [u8; 3]> = HashMap::new();
    for layer in &raw_layers {
        let (_, rgb) = resolve_layer_color(layer, options.light_viewport_background);
        layer_color_map.insert(layer.name.to_ascii_lowercase(), rgb);
    }

    // 3. ENTITIES
    let mut entities: Vec<ImportedEntity> = Vec::new();
    let mut skipped_map: HashMap<String, usize> = HashMap::new();
    let mut referenced_layers: HashSet<String> = HashSet::new();
    let mut referenced_linetypes: HashSet<String> = HashSet::new();
    let mut entity_index = 0usize;

    if let Some((e_lo, e_hi)) = sections.entities {
        let mut i = e_lo;
        while i < e_hi {
            if pairs[i].code != 0 {
                i += 1;
                continue;
            }
            let kind_bytes = pairs[i].value.trim_ascii();
            if matches!(kind_bytes, b"SECTION" | b"ENDSEC" | b"TABLE" | b"ENDTAB") {
                i += 1;
                continue;
            }
            if entity_index >= MAX_ENTITIES {
                return Err(DxfImportError::LimitExceeded("ENTITIES count limit"));
            }

            if kind_bytes == b"POLYLINE" {
                let (res, next_i) = parse_polyline_entity(
                    &pairs,
                    i,
                    e_hi,
                    options.ignore_thickness,
                    options.wide_polylines_as_surfaces,
                    unit_scale,
                    text_enc,
                );
                match res {
                    Ok((common, geometry)) => {
                        record_imported_entity(
                            entity_index,
                            common,
                            geometry,
                            &layer_color_map,
                            options.light_viewport_background,
                            &mut referenced_layers,
                            &mut referenced_linetypes,
                            &mut entities,
                        );
                    }
                    Err((common, reason)) => {
                        push_bad_entity(
                            &mut bad_objects,
                            "POLYLINE",
                            entity_index,
                            common.handle,
                            Some(common.layer),
                            reason,
                            options.verbose_bad_object_report,
                        );
                    }
                }
                entity_index += 1;
                i = next_i;
                continue;
            }

            let j = next_code0(&pairs, i + 1, e_hi);
            let body = &pairs[i + 1..j];
            let kind_name = decode_text_with(kind_bytes, text_enc);

            if matches!(
                kind_bytes,
                b"LINE" | b"ARC" | b"CIRCLE" | b"LWPOLYLINE" | b"SPLINE" | b"3DFACE"
            ) {
                match parse_common(body, options.ignore_thickness, unit_scale, text_enc) {
                    Ok(common) => {
                        let geom_res = match kind_bytes {
                            b"LINE" => parse_line_entity(body, unit_scale),
                            b"ARC" => parse_arc_entity(body, common.extrusion, unit_scale),
                            b"CIRCLE" => parse_circle_entity(body, common.extrusion, unit_scale),
                            b"LWPOLYLINE" => parse_lwpolyline_entity(
                                body,
                                common.extrusion,
                                options.wide_polylines_as_surfaces,
                                unit_scale,
                            ),
                            b"SPLINE" => parse_spline_entity(body, unit_scale),
                            b"3DFACE" => parse_3dface_entity(body, unit_scale),
                            _ => Err("unsupported entity"),
                        };
                        match geom_res {
                            Ok(geometry) => {
                                record_imported_entity(
                                    entity_index,
                                    common,
                                    geometry,
                                    &layer_color_map,
                                    options.light_viewport_background,
                                    &mut referenced_layers,
                                    &mut referenced_linetypes,
                                    &mut entities,
                                );
                            }
                            Err(reason) => {
                                push_bad_entity(
                                    &mut bad_objects,
                                    &kind_name,
                                    entity_index,
                                    common.handle,
                                    Some(common.layer),
                                    reason,
                                    options.verbose_bad_object_report,
                                );
                            }
                        }
                    }
                    Err(reason) => {
                        push_bad_entity(
                            &mut bad_objects,
                            &kind_name,
                            entity_index,
                            None,
                            None,
                            reason,
                            options.verbose_bad_object_report,
                        );
                    }
                }
            } else {
                *skipped_map.entry(kind_name).or_insert(0) += 1;
            }

            entity_index += 1;
            i = j;
        }
    }

    // Filter layers according to `import_unreferenced_layers`.
    let mut seen_layer_keys = HashSet::new();
    let mut layers = Vec::new();
    for raw in raw_layers {
        let key = raw.name.to_ascii_lowercase();
        let is_ref = referenced_layers.contains(&key);
        seen_layer_keys.insert(key);
        if is_ref || options.import_unreferenced_layers {
            let lt_key = raw.linetype.to_ascii_lowercase();
            if lt_key != "bylayer" && lt_key != "byblock" {
                referenced_linetypes.insert(lt_key);
            }
            let (color, resolved_rgb) =
                resolve_layer_color(&raw, options.light_viewport_background);
            layers.push(ImportedLayer {
                name: raw.name,
                color,
                resolved_rgb,
                linetype: raw.linetype,
                frozen: raw.frozen,
                locked: raw.locked,
                is_off: raw.is_off,
                is_referenced: is_ref,
            });
        }
    }
    // Synthesize any layer referenced by an imported entity that wasn't in the LAYER table.
    let mut extra_layers: Vec<String> = entities
        .iter()
        .filter(|e| !seen_layer_keys.contains(&e.layer.to_ascii_lowercase()))
        .map(|e| e.layer.clone())
        .collect();
    extra_layers.sort();
    extra_layers.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    for name in extra_layers {
        let key = name.to_ascii_lowercase();
        if seen_layer_keys.insert(key) {
            referenced_linetypes.insert("continuous".to_owned());
            let color = resolve_aci_color(7, options.light_viewport_background);
            let rgb = match color {
                ColorValue::Aci { rgb, .. } => rgb,
                _ => [0, 0, 0],
            };
            layers.push(ImportedLayer {
                name,
                color,
                resolved_rgb: rgb,
                linetype: "Continuous".to_owned(),
                frozen: false,
                locked: false,
                is_off: false,
                is_referenced: true,
            });
        }
    }

    // Filter linetypes according to `import_unreferenced_linetypes`.
    let mut linetypes = Vec::new();
    for raw in raw_linetypes {
        let key = raw.name.to_ascii_lowercase();
        let is_ref = referenced_linetypes.contains(&key);
        if is_ref || options.import_unreferenced_linetypes {
            linetypes.push(ImportedLinetype {
                name: raw.name,
                description: raw.description,
                total_pattern_length: raw.total_pattern_length,
                dashes: raw.dashes,
                is_referenced: is_ref,
            });
        }
    }

    let mut skipped_entities: Vec<SkippedEntityCount> = skipped_map
        .into_iter()
        .map(|(entity_type, count)| SkippedEntityCount { entity_type, count })
        .collect();
    skipped_entities.sort_by(|a, b| a.entity_type.cmp(&b.entity_type));

    let bad_object_report =
        format_bad_object_report(&bad_objects, options.verbose_bad_object_report);

    Ok(DxfImportResult {
        acad_version,
        header_insunits,
        header_measurement,
        source_units,
        doc_units: options.doc_units,
        unit_scale,
        layers,
        linetypes,
        cplanes,
        entities,
        bad_objects,
        bad_object_report,
        skipped_entities,
    })
}

fn resolve_layer_color(layer: &RawLayer, light_bg: bool) -> (ColorValue, [u8; 3]) {
    if let Some(rgb) = layer.true_color {
        return (ColorValue::TrueColor(rgb), rgb);
    }
    let color = resolve_aci_color(layer.aci, light_bg);
    let rgb = match color {
        ColorValue::Aci { rgb, .. } => rgb,
        ColorValue::TrueColor(rgb) => rgb,
        ColorValue::ByLayer | ColorValue::ByBlock => {
            if light_bg {
                [0, 0, 0]
            } else {
                [255, 255, 255]
            }
        }
    };
    (color, rgb)
}

#[allow(clippy::too_many_arguments)]
fn record_imported_entity(
    entity_index: usize,
    common: EntityCommon,
    geometry: ImportedGeometry,
    layer_color_map: &HashMap<String, [u8; 3]>,
    light_bg: bool,
    referenced_layers: &mut HashSet<String>,
    referenced_linetypes: &mut HashSet<String>,
    entities: &mut Vec<ImportedEntity>,
) {
    referenced_layers.insert(common.layer.to_ascii_lowercase());
    if let Some(lt) = &common.linetype {
        let lt_key = lt.to_ascii_lowercase();
        if lt_key != "bylayer" && lt_key != "byblock" {
            referenced_linetypes.insert(lt_key);
        }
    }
    let (color, resolved_rgb) = resolve_entity_color(&common, layer_color_map, light_bg);
    entities.push(ImportedEntity {
        entity_index,
        handle: common.handle,
        layer: common.layer,
        linetype: common.linetype,
        color,
        resolved_rgb,
        thickness: common.thickness,
        user_text: common.user_text,
        geometry,
    });
}

fn push_bad_entity(
    bad_objects: &mut Vec<BadObjectDiagnostic>,
    kind: &str,
    entity_index: usize,
    handle: Option<String>,
    layer: Option<String>,
    reason: &str,
    verbose: bool,
) {
    let detail = verbose.then(|| {
        format!(
            "DXF {kind} #{} (handle={}, layer={}): {reason}",
            entity_index,
            handle.as_deref().unwrap_or("<none>"),
            layer.as_deref().unwrap_or("<unknown>")
        )
    });
    bad_objects.push(BadObjectDiagnostic {
        record_kind: kind.to_owned(),
        entity_index: Some(entity_index),
        handle,
        layer,
        reason: reason.to_owned(),
        detail,
    });
}

fn format_bad_object_report(bad_objects: &[BadObjectDiagnostic], verbose: bool) -> Vec<String> {
    if bad_objects.is_empty() {
        return Vec::new();
    }
    if verbose {
        bad_objects
            .iter()
            .map(|d| {
                d.detail.clone().unwrap_or_else(|| {
                    format!(
                        "DXF {} ({}): {}",
                        d.record_kind,
                        d.handle.as_deref().unwrap_or("<none>"),
                        d.reason
                    )
                })
            })
            .collect()
    } else {
        vec![format!(
            "DXFImport skipped {} malformed object(s); enable VerboseBadObjectReport for details",
            bad_objects.len()
        )]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrap_dxf(header: &str, tables: &str, entities: &str) -> Vec<u8> {
        format!(
            "0\nSECTION\n2\nHEADER\n{header}0\nENDSEC\n\
             0\nSECTION\n2\nTABLES\n{tables}0\nENDSEC\n\
             0\nSECTION\n2\nENTITIES\n{entities}0\nENDSEC\n\
             0\nEOF\n"
        )
        .into_bytes()
    }

    #[test]
    fn aci7_depends_on_viewport_background() {
        assert_eq!(
            resolve_aci_color(7, true),
            ColorValue::Aci {
                index: 7,
                rgb: [0, 0, 0],
                approximated: false,
            }
        );
        assert_eq!(
            resolve_aci_color(7, false),
            ColorValue::Aci {
                index: 7,
                rgb: [255, 255, 255],
                approximated: false,
            }
        );
    }

    #[test]
    fn rejects_binary_dxf_and_truncated_stream() {
        let mut bin = BINARY_DXF_SENTINEL.to_vec();
        bin.extend_from_slice(b"extra");
        assert_eq!(
            import_dxf(&bin, &DxfImportOptions::default()),
            Err(DxfImportError::BinaryDxfUnsupported)
        );
        assert_eq!(
            import_dxf(b"0\nSECTION\n2\n", &DxfImportOptions::default()),
            Err(DxfImportError::TruncatedStream)
        );
    }

    #[test]
    fn line_arc_circle_lwpolyline_and_spline_import_as_exact_curves() {
        let entities = "\
0\nLINE\n8\nL1\n10\n0\n20\n0\n30\n0\n11\n10\n21\n5\n31\n0\n\
0\nARC\n8\nL1\n10\n1\n20\n2\n30\n0\n40\n5\n50\n0\n51\n90\n\
0\nCIRCLE\n8\nL1\n10\n3\n20\n4\n30\n0\n40\n2.5\n\
0\nLWPOLYLINE\n8\nL1\n70\n0\n10\n0\n20\n0\n42\n1.0\n10\n4\n20\n0\n10\n4\n20\n3\n\
0\nSPLINE\n8\nL1\n70\n8\n71\n3\n72\n8\n73\n4\n\
40\n0\n40\n0\n40\n0\n40\n0\n40\n1\n40\n1\n40\n1\n40\n1\n\
10\n0\n20\n0\n30\n0\n10\n1\n20\n2\n30\n0\n10\n2\n20\n-1\n30\n0\n10\n3\n20\n0\n30\n0\n";
        let dxf = wrap_dxf("9\n$INSUNITS\n70\n4\n", "", entities);
        let res = import_dxf(&dxf, &DxfImportOptions::default()).expect("valid DXF");
        assert_eq!(res.entities.len(), 5);
        assert!(matches!(
            res.entities[0].geometry,
            ImportedGeometry::Line { .. }
        ));
        assert!(matches!(
            res.entities[1].geometry,
            ImportedGeometry::Arc(ArcData { radius, .. }) if (radius - 5.0).abs() < 1e-12
        ));
        assert!(matches!(
            res.entities[2].geometry,
            ImportedGeometry::Circle(CircleData { radius, .. }) if (radius - 2.5).abs() < 1e-12
        ));
        match &res.entities[3].geometry {
            ImportedGeometry::Polycurve { segments, closed } => {
                assert!(!closed);
                assert_eq!(segments.len(), 2);
                assert!(matches!(segments[0], PolycurveSegment::Arc(_)));
                assert!(matches!(segments[1], PolycurveSegment::Line { .. }));
            }
            other => panic!("expected Polycurve, got {other:?}"),
        }
        assert!(matches!(
            res.entities[4].geometry,
            ImportedGeometry::NurbsCurve(NurbsCurveData { degree: 3, .. })
        ));
    }

    #[test]
    fn unit_scaling_and_thickness_toggle() {
        let dxf = wrap_dxf(
            "9\n$INSUNITS\n70\n1\n", // Inches -> 25.4 mm
            "",
            "0\nLINE\n8\n0\n39\n2.0\n10\n1\n20\n0\n30\n0\n11\n2\n21\n0\n31\n0\n",
        );
        let keep = import_dxf(
            &dxf,
            &DxfImportOptions {
                ignore_thickness: false,
                doc_units: DxfUnit::Millimeters,
                ..DxfImportOptions::default()
            },
        )
        .expect("import with thickness");
        assert!((keep.unit_scale - 25.4).abs() < 1e-12);
        assert_eq!(keep.entities[0].thickness, Some(50.8));
        assert_eq!(
            keep.entities[0].geometry,
            ImportedGeometry::Line {
                start: [25.4, 0.0, 0.0],
                end: [50.8, 0.0, 0.0],
            }
        );

        let ignored = import_dxf(
            &dxf,
            &DxfImportOptions {
                ignore_thickness: true,
                doc_units: DxfUnit::Millimeters,
                ..DxfImportOptions::default()
            },
        )
        .expect("import ignoring thickness");
        assert_eq!(ignored.entities[0].thickness, None);
    }

    #[test]
    fn bad_object_diagnostics_respect_verbosity() {
        let dxf = wrap_dxf(
            "",
            "",
            "0\nARC\n5\nA1\n8\nBadLayer\n10\n0\n20\n0\n30\n0\n40\n-3\n50\n0\n51\n90\n\
             0\nLINE\n8\n0\n10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n",
        );
        let terse = import_dxf(&dxf, &DxfImportOptions::default()).expect("terse");
        assert_eq!(terse.entities.len(), 1);
        assert_eq!(terse.bad_objects.len(), 1);
        assert!(terse.bad_objects[0].detail.is_none());
        assert_eq!(terse.bad_object_report.len(), 1);

        let verbose = import_dxf(
            &dxf,
            &DxfImportOptions {
                verbose_bad_object_report: true,
                ..DxfImportOptions::default()
            },
        )
        .expect("verbose");
        assert_eq!(verbose.bad_objects.len(), 1);
        let detail = verbose.bad_objects[0].detail.as_deref().unwrap_or("");
        assert!(detail.contains("ARC"));
        assert!(detail.contains("A1"));
        assert!(detail.contains("BadLayer"));
    }
}
