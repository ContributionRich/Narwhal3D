//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Named-scheme DXF exporter built on top of `dxf`, `dxf_approx`, and `aci_colors`.
//!
//! Supports DXF generations `R12` (`AC1009`), `R2007` (`AC1021`), `R2010` (`AC1024`),
//! `R2013` (`AC1027`), and `R2018` (`AC1032`), curve output styles (`Natural`,
//! `Polylines`, `Lines`), 2-D CAM presets (`CamMetric`, `CamImperial`), and
//! explicit surface/mesh export modes (`CurvesOnly`, `Faces3D`, `Polyface`).
//!
//! Exactness invariant:
//! - Under `Natural`, horizontal `LINE`/`CIRCLE`/`ARC` stay exact analytic entities
//!   with `max_deviation == 0.0`, and `SPLINE` stays an exact `SPLINE` entity when
//!   the target DXF version supports it (`R2007` and later).
//! - Any approximation (`SPLINE` under `R12`, `CIRCLE`/`ARC`/`SPLINE` under
//!   `Polylines` or `Lines`, or tilted arcs without extrusion OCS) stays within the
//!   requested chordal `tolerance` using a conservative continuous span bound (plus
//!   coordinate-rounding error accounting) and reports its bound/measured `max_deviation`,
//!   or returns `ExportError::ToleranceNotMet` if the budget cannot meet it.
//! - Empty polycurves and degenerate `< 2`-point polylines are skipped cleanly
//!   without error or crash (related to `#545`).

use crate::detmath::DetMath;
use std::cell::Cell;
use std::collections::HashMap;
use std::f64::consts::PI;

use crate::aci_colors::{rgb_to_aci, Rgb, Value};
use crate::dxf::unit_codes_by_name;
use crate::dxf_approx::chord_distance;
use crate::nearest::Nurbs;

/// Maximum objects accepted in one export request.
pub const MAX_EXPORT_OBJECTS: usize = 65_536;
/// Maximum DXF entities emitted in one export file.
pub const MAX_EXPORT_ENTITIES: usize = 5_000_000;
/// Maximum DXF output bytes produced in one export file (32 MiB).
pub const MAX_EXPORT_BYTES: usize = 33_554_432;
/// Maximum nested `PolyCurve` depth allowed in one curve tree.
pub const MAX_POLYCURVE_DEPTH: usize = 32;
/// Maximum adaptive subdivision depth per span for curve approximation.
const MAX_SUBDIV_DEPTH: u32 = 18;
/// Maximum points per approximated curve entity.
const MAX_APPROX_POINTS: usize = 65_536;
/// Default chordal tolerance in model units.
pub const DEFAULT_TOLERANCE: f64 = 0.01;

/// Target DXF file generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DxfVersion {
    R12,
    R2007,
    R2010,
    R2013,
    R2018,
}

impl DxfVersion {
    /// Header `$ACADVER` string.
    pub fn acad_ver(self) -> &'static str {
        match self {
            Self::R12 => "AC1009",
            Self::R2007 => "AC1021",
            Self::R2010 => "AC1024",
            Self::R2013 => "AC1027",
            Self::R2018 => "AC1032",
        }
    }

    /// Whether this DXF version preserves exact `SPLINE` entities here.
    pub fn supports_spline(self) -> bool {
        !matches!(self, Self::R12)
    }

    /// Whether this DXF version supports UTF-8 strings, group-code 420 true colors,
    /// and `100` subclass markers.
    pub fn supports_modern_records(self) -> bool {
        !matches!(self, Self::R12)
    }

    /// Parse a version label or `$ACADVER` code (case-insensitive).
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_uppercase().as_str() {
            "R12" | "AC1009" => Some(Self::R12),
            "R2007" | "2007" | "AC1021" => Some(Self::R2007),
            "R2010" | "2010" | "AC1024" => Some(Self::R2010),
            "R2013" | "2013" | "AC1027" => Some(Self::R2013),
            "R2018" | "2018" | "AC1032" => Some(Self::R2018),
            _ => None,
        }
    }

    /// Canonical display name.
    pub fn name(self) -> &'static str {
        match self {
            Self::R12 => "R12",
            Self::R2007 => "2007",
            Self::R2010 => "2010",
            Self::R2013 => "2013",
            Self::R2018 => "2018",
        }
    }
}

/// How curves are represented in the exported DXF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CurveStyle {
    /// Keep analytic `LINE`/`CIRCLE`/`ARC` and exact `SPLINE` when version allows.
    Natural,
    /// Approximate curved segments into `POLYLINE` entities within tolerance.
    Polylines,
    /// Approximate all curves into `LINE` segments within tolerance.
    Lines,
}

impl CurveStyle {
    /// Parse a curve style name (case-insensitive).
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "natural" => Some(Self::Natural),
            "polylines" | "polyline" => Some(Self::Polylines),
            "lines" | "line" => Some(Self::Lines),
            _ => None,
        }
    }

    /// Canonical display name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Natural => "Natural",
            Self::Polylines => "Polylines",
            Self::Lines => "Lines",
        }
    }
}

/// How surface/mesh objects are exported when not filtered out by a curves-only preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceStyle {
    /// Skip non-curve objects (curves-only export).
    CurvesOnly,
    /// Emit faceted triangle/quad mesh faces as DXF `3DFACE` entities.
    Faces3D,
    /// Emit faceted triangle/quad mesh as a DXF polyface `POLYLINE` (`70 = 64`).
    Polyface,
}

impl SurfaceStyle {
    /// Parse a surface export style name (case-insensitive).
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "curvesonly" | "curves_only" | "skip" | "none" => Some(Self::CurvesOnly),
            "3dface" | "3dfaces" | "faces3d" | "mesh" => Some(Self::Faces3D),
            "polyface" | "polyfacemesh" => Some(Self::Polyface),
            _ => None,
        }
    }

    /// Canonical display name.
    pub fn name(self) -> &'static str {
        match self {
            Self::CurvesOnly => "CurvesOnly",
            Self::Faces3D => "3DFace",
            Self::Polyface => "Polyface",
        }
    }
}

/// Standard DXF `$INSUNITS` unit choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportUnit {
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
}

impl ExportUnit {
    /// Canonical unit string matching `dxf::writer_units`.
    pub fn canonical_name(self) -> &'static str {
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
        }
    }

    /// Resolve `$INSUNITS` and optional `$MEASUREMENT` via `dxf.rs`.
    pub fn dxf_codes(self) -> (i64, Option<i64>) {
        unit_codes_by_name(self.canonical_name().as_bytes())
    }

    /// Parse a unit name or common abbreviation (case-insensitive).
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "unitless" | "none" => Some(Self::Unitless),
            "inches" | "inch" | "in" => Some(Self::Inches),
            "feet" | "foot" | "ft" => Some(Self::Feet),
            "miles" | "mile" | "mi" => Some(Self::Miles),
            "millimeters" | "millimeter" | "millimetres" | "mm" => Some(Self::Millimeters),
            "centimeters" | "centimeter" | "centimetres" | "cm" => Some(Self::Centimeters),
            "meters" | "meter" | "metres" | "m" => Some(Self::Meters),
            "kilometers" | "kilometer" | "kilometres" | "km" => Some(Self::Kilometers),
            "microinches" | "microinch" => Some(Self::Microinches),
            "mils" | "mil" => Some(Self::Mils),
            "yards" | "yard" | "yd" => Some(Self::Yards),
            "angstroms" | "angstrom" => Some(Self::Angstroms),
            "nanometers" | "nanometer" | "nm" => Some(Self::Nanometers),
            "microns" | "micron" | "um" => Some(Self::Microns),
            "decimeters" | "decimeter" | "dm" => Some(Self::Decimeters),
            "dekameters" | "dekameter" | "dam" => Some(Self::Dekameters),
            "hectometers" | "hectometer" | "hm" => Some(Self::Hectometers),
            "gigameters" | "gigameter" | "gm" => Some(Self::Gigameters),
            _ => None,
        }
    }
}

/// Named DXF export schemes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportScheme {
    R12Natural,
    R12Polylines,
    R12Lines,
    R2007Natural,
    R2010Natural,
    R2013Natural,
    R2018Natural,
    CamMetric,
    CamImperial,
}

impl ExportScheme {
    /// Canonical scheme name.
    pub fn name(self) -> &'static str {
        match self {
            Self::R12Natural => "R12Natural",
            Self::R12Polylines => "R12Polylines",
            Self::R12Lines => "R12Lines",
            Self::R2007Natural => "R2007Natural",
            Self::R2010Natural => "R2010Natural",
            Self::R2013Natural => "R2013Natural",
            Self::R2018Natural => "R2018Natural",
            Self::CamMetric => "CamMetric",
            Self::CamImperial => "CamImperial",
        }
    }

    /// Parse a named scheme (case-insensitive, supporting compact and spaced aliases).
    pub fn parse(text: &str) -> Option<Self> {
        let normalized: String = text
            .trim()
            .chars()
            .filter(|c| !c.is_ascii_whitespace() && *c != '_' && *c != '-')
            .map(|c| c.to_ascii_lowercase())
            .collect();
        match normalized.as_str() {
            "default" | "r12natural" | "r12" => Some(Self::R12Natural),
            "r12polylines" | "polylines" => Some(Self::R12Polylines),
            "r12lines" | "lines" => Some(Self::R12Lines),
            "r2007natural" | "r2007" | "2007" | "2007natural" => Some(Self::R2007Natural),
            "r2010natural" | "r2010" | "2010" | "2010natural" => Some(Self::R2010Natural),
            "r2013natural" | "r2013" | "2013" | "2013natural" => Some(Self::R2013Natural),
            "r2018natural" | "r2018" | "2018" | "2018natural" | "natural" => {
                Some(Self::R2018Natural)
            }
            "cammetric" | "cammillimeters" => Some(Self::CamMetric),
            "camimperial" | "caminches" => Some(Self::CamImperial),
            _ => None,
        }
    }

    /// Default configuration associated with this named scheme.
    pub fn options(self) -> SchemeOptions {
        match self {
            Self::R12Natural => SchemeOptions {
                scheme: self,
                version: DxfVersion::R12,
                curve_style: CurveStyle::Natural,
                surface_style: SurfaceStyle::Faces3D,
                project_2d: false,
                curves_only: false,
                unit: ExportUnit::Millimeters,
                tolerance: DEFAULT_TOLERANCE,
            },
            Self::R12Polylines => SchemeOptions {
                scheme: self,
                version: DxfVersion::R12,
                curve_style: CurveStyle::Polylines,
                surface_style: SurfaceStyle::Faces3D,
                project_2d: false,
                curves_only: false,
                unit: ExportUnit::Millimeters,
                tolerance: DEFAULT_TOLERANCE,
            },
            Self::R12Lines => SchemeOptions {
                scheme: self,
                version: DxfVersion::R12,
                curve_style: CurveStyle::Lines,
                surface_style: SurfaceStyle::Faces3D,
                project_2d: false,
                curves_only: false,
                unit: ExportUnit::Millimeters,
                tolerance: DEFAULT_TOLERANCE,
            },
            Self::R2007Natural => SchemeOptions {
                scheme: self,
                version: DxfVersion::R2007,
                curve_style: CurveStyle::Natural,
                surface_style: SurfaceStyle::Faces3D,
                project_2d: false,
                curves_only: false,
                unit: ExportUnit::Millimeters,
                tolerance: DEFAULT_TOLERANCE,
            },
            Self::R2010Natural => SchemeOptions {
                scheme: self,
                version: DxfVersion::R2010,
                curve_style: CurveStyle::Natural,
                surface_style: SurfaceStyle::Faces3D,
                project_2d: false,
                curves_only: false,
                unit: ExportUnit::Millimeters,
                tolerance: DEFAULT_TOLERANCE,
            },
            Self::R2013Natural => SchemeOptions {
                scheme: self,
                version: DxfVersion::R2013,
                curve_style: CurveStyle::Natural,
                surface_style: SurfaceStyle::Faces3D,
                project_2d: false,
                curves_only: false,
                unit: ExportUnit::Millimeters,
                tolerance: DEFAULT_TOLERANCE,
            },
            Self::R2018Natural => SchemeOptions {
                scheme: self,
                version: DxfVersion::R2018,
                curve_style: CurveStyle::Natural,
                surface_style: SurfaceStyle::Faces3D,
                project_2d: false,
                curves_only: false,
                unit: ExportUnit::Millimeters,
                tolerance: DEFAULT_TOLERANCE,
            },
            Self::CamMetric => SchemeOptions {
                scheme: self,
                version: DxfVersion::R12,
                curve_style: CurveStyle::Natural,
                surface_style: SurfaceStyle::CurvesOnly,
                project_2d: true,
                curves_only: true,
                unit: ExportUnit::Millimeters,
                tolerance: DEFAULT_TOLERANCE,
            },
            Self::CamImperial => SchemeOptions {
                scheme: self,
                version: DxfVersion::R12,
                curve_style: CurveStyle::Natural,
                surface_style: SurfaceStyle::CurvesOnly,
                project_2d: true,
                curves_only: true,
                unit: ExportUnit::Inches,
                tolerance: 0.001,
            },
        }
    }
}

/// Complete DXF export options derived from a named scheme (with optional overrides).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SchemeOptions {
    pub scheme: ExportScheme,
    pub version: DxfVersion,
    pub curve_style: CurveStyle,
    pub surface_style: SurfaceStyle,
    pub project_2d: bool,
    pub curves_only: bool,
    pub unit: ExportUnit,
    pub tolerance: f64,
}

impl Default for SchemeOptions {
    fn default() -> Self {
        ExportScheme::R12Natural.options()
    }
}

/// Color specification for DXF layers and entities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerColor {
    /// Concrete AutoCAD Color Index (`1..=255`).
    Aci(u8),
    /// 24-bit RGB color; mapped to nearest standard ACI via `aci_colors` when needed.
    Rgb([u8; 3]),
}

impl LayerColor {
    /// Resolve concrete ACI color (`1..=255`), reusing `aci_colors::rgb_to_aci` for RGB.
    pub fn to_aci(self) -> (u8, bool) {
        match self {
            Self::Aci(index) => {
                let clamped = if index == 0 { 7 } else { index };
                (clamped, true)
            }
            Self::Rgb([r, g, b]) => {
                let items = [
                    Value::Int(i128::from(r)),
                    Value::Int(i128::from(g)),
                    Value::Int(i128::from(b)),
                ];
                match rgb_to_aci(Rgb::Items(&items)) {
                    Ok((aci, exact)) => (aci, exact),
                    Err(_) => (7, false),
                }
            }
        }
    }

    /// Packed 24-bit RGB integer if `Rgb`.
    pub fn packed_rgb(self) -> Option<u32> {
        match self {
            Self::Aci(_) => None,
            Self::Rgb([r, g, b]) => Some((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)),
        }
    }
}

/// A DXF layer table entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DxfLayer {
    pub name: String,
    pub color: LayerColor,
}

/// A B-spline / NURBS curve in DXF SPLINE convention (`knots.len() == cvs.len() + degree + 1`).
#[derive(Clone, Debug, PartialEq)]
pub struct DxfSpline {
    pub degree: usize,
    pub knots: Vec<f64>,
    pub control_points: Vec<[f64; 3]>,
    pub weights: Vec<f64>,
    pub closed: bool,
}

impl DxfSpline {
    /// Construct a clamped cubic B-spline from a connected cubic Bezier chain (`3n + 1` points).
    pub fn from_cubic_bezier_chain(
        points: Vec<[f64; 3]>,
        closed: bool,
    ) -> Result<Self, ExportError> {
        let pc = points.len();
        if pc < 4 || !(pc - 1).is_multiple_of(3) {
            return Err(ExportError::InvalidSpline(
                "cubic Bezier chain requires 3n + 1 control points with n >= 1",
            ));
        }
        let spans = (pc - 1) / 3;
        let mut knots = Vec::with_capacity(pc + 4);
        knots.extend(std::iter::repeat_n(0.0, 4));
        for span in 1..spans {
            let k = span as f64;
            knots.extend(std::iter::repeat_n(k, 3));
        }
        knots.extend(std::iter::repeat_n(spans as f64, 4));
        Ok(Self {
            degree: 3,
            knots,
            control_points: points,
            weights: Vec::new(),
            closed,
        })
    }
}

/// An exact or polycurve input curve for DXF export.
///
/// For horizontal `Arc` (`normal` parallel to `±Z`), `start_deg` and `end_deg`
/// follow World XY endpoint angles (matching `export_commands.py`): when
/// `normal[2] < 0`, the arc runs clockwise from `start_deg` to `end_deg` in
/// World XY, so DXF export swaps them to preserve the CCW World XY locus.
#[derive(Clone, Debug, PartialEq)]
pub enum DxfCurve {
    Line {
        start: [f64; 3],
        end: [f64; 3],
    },
    Circle {
        center: [f64; 3],
        normal: [f64; 3],
        radius: f64,
    },
    Arc {
        center: [f64; 3],
        normal: [f64; 3],
        radius: f64,
        start_deg: f64,
        end_deg: f64,
    },
    Polyline {
        points: Vec<[f64; 3]>,
        closed: bool,
    },
    Spline(DxfSpline),
    PolyCurve {
        segments: Vec<DxfCurve>,
    },
}

impl Drop for DxfCurve {
    /// Iteratively dismantle nested `PolyCurve` children so dropping arbitrarily
    /// deep inputs never overflows the call stack.
    fn drop(&mut self) {
        if let Self::PolyCurve { segments } = self {
            let mut work = std::mem::take(segments);
            while let Some(mut node) = work.pop() {
                if let Self::PolyCurve { segments: inner } = &mut node {
                    work.append(inner);
                }
            }
        }
    }
}

impl DxfCurve {
    /// Convenience constructor for a horizontal circle in a plane parallel to World XY.
    pub fn circle_xy(center: [f64; 3], radius: f64) -> Self {
        Self::Circle {
            center,
            normal: [0.0, 0.0, 1.0],
            radius,
        }
    }

    /// Convenience constructor for a horizontal arc in a plane parallel to World XY.
    pub fn arc_xy(center: [f64; 3], radius: f64, start_deg: f64, end_deg: f64) -> Self {
        Self::Arc {
            center,
            normal: [0.0, 0.0, 1.0],
            radius,
            start_deg,
            end_deg,
        }
    }

    /// Check iterative nesting depth does not exceed [`MAX_POLYCURVE_DEPTH`].
    pub fn validate_depth(&self) -> Result<(), ExportError> {
        let mut stack = vec![(self, 0usize)];
        while let Some((node, depth)) = stack.pop() {
            if depth > MAX_POLYCURVE_DEPTH {
                return Err(ExportError::PolyCurveTooDeep);
            }
            if let Self::PolyCurve { segments } = node {
                for seg in segments {
                    stack.push((seg, depth + 1));
                }
            }
        }
        Ok(())
    }
}

/// A faceted mesh representing a surface/solid tessellation for non-CAM export modes.
#[derive(Clone, Debug, PartialEq)]
pub struct DxfMesh {
    pub vertices: Vec<[f64; 3]>,
    pub faces: Vec<Vec<usize>>,
}

/// Exportable object geometry.
#[derive(Clone, Debug, PartialEq)]
pub enum DxfGeometry {
    Curve(DxfCurve),
    SurfaceMesh(DxfMesh),
}

/// One object submitted to DXF export.
#[derive(Clone, Debug, PartialEq)]
pub struct DxfExportObject {
    pub layer: String,
    pub color: Option<LayerColor>,
    pub geometry: DxfGeometry,
}

/// Full input to [`export_dxf`].
#[derive(Clone, Debug, PartialEq)]
pub struct DxfExportInput {
    pub layers: Vec<DxfLayer>,
    pub objects: Vec<DxfExportObject>,
    pub scheme: SchemeOptions,
}

/// Per-approximated-entity deviation record.
#[derive(Clone, Debug, PartialEq)]
pub struct ApproximationRecord {
    pub object_index: usize,
    pub source_kind: &'static str,
    pub target_kind: &'static str,
    pub max_deviation: f64,
    pub segment_count: usize,
}

/// Output and verification report produced by [`export_dxf`].
#[derive(Clone, Debug, PartialEq)]
pub struct DxfExportReport {
    pub dxf_bytes: Vec<u8>,
    pub version: DxfVersion,
    pub scheme: ExportScheme,
    pub unit: ExportUnit,
    pub insunits: i64,
    pub entity_count: usize,
    pub exact_entity_count: usize,
    pub approximated_count: usize,
    pub max_deviation: f64,
    pub approximations: Vec<ApproximationRecord>,
    pub skipped_non_curves: usize,
    pub skipped_empty: usize,
    pub mesh_entity_count: usize,
}

/// Typed validation/export failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportError {
    InvalidTolerance,
    ToleranceNotMet,
    NonFiniteCoordinate,
    InvalidRadius,
    InvalidNormal,
    InvalidSpline(&'static str),
    InvalidMesh(&'static str),
    InvalidLayerName,
    PolyCurveTooDeep,
    LimitExceeded,
}

impl ExportError {
    /// Human-readable error message.
    pub fn message(&self) -> &'static str {
        match self {
            Self::InvalidTolerance => "DXF export tolerance must be finite and positive",
            Self::ToleranceNotMet => {
                "DXF curve approximation could not achieve the requested tolerance within limits"
            }
            Self::NonFiniteCoordinate => "DXF export geometry contains a non-finite coordinate",
            Self::InvalidRadius => "DXF circle or arc radius must be finite and positive",
            Self::InvalidNormal => "DXF circle or arc normal must be finite and non-zero",
            Self::InvalidSpline(msg) => msg,
            Self::InvalidMesh(msg) => msg,
            Self::InvalidLayerName => {
                "DXF layer name is invalid or incompatible with target DXF version"
            }
            Self::PolyCurveTooDeep => "DXF polycurve nesting depth exceeds limit",
            Self::LimitExceeded => {
                "DXF export record, entity, integer width, or byte limit exceeded"
            }
        }
    }
}

fn encode_layer_name(name: &str, version: DxfVersion) -> Result<Vec<u8>, ExportError> {
    if name.is_empty()
        || name.chars().count() > 255
        || name.bytes().any(|b| {
            matches!(
                b,
                b'\0'
                    ..=b'\x1f'
                        | b'<'
                        | b'>'
                        | b'/'
                        | b'\\'
                        | b'"'
                        | b':'
                        | b';'
                        | b'?'
                        | b'*'
                        | b'|'
                        | b'='
            )
        })
    {
        return Err(ExportError::InvalidLayerName);
    }
    if version.supports_modern_records() {
        Ok(name.as_bytes().to_vec())
    } else {
        let mut out = Vec::with_capacity(name.len());
        for ch in name.chars() {
            if (ch as u32) > 255 {
                return Err(ExportError::InvalidLayerName);
            }
            out.push(ch as u8);
        }
        if out.len() > 31 {
            return Err(ExportError::InvalidLayerName);
        }
        Ok(out)
    }
}

fn point_finite(p: [f64; 3]) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[2].is_finite()
}

fn project(p: [f64; 3], project_2d: bool) -> [f64; 3] {
    if project_2d {
        [p[0], p[1], 0.0]
    } else {
        p
    }
}

fn format_dxf_f64(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else {
        value.to_string()
    }
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm3(v: [f64; 3]) -> Option<[f64; 3]> {
    if !point_finite(v) {
        return None;
    }
    let scale = v[0].abs().max(v[1].abs()).max(v[2].abs());
    if !scale.is_finite() || scale == 0.0 {
        return None;
    }
    let s = [v[0] / scale, v[1] / scale, v[2] / scale];
    let len = dot3(s, s).sqrt();
    if !len.is_finite() || len == 0.0 {
        return None;
    }
    Some([s[0] / len, s[1] / len, s[2] / len])
}

fn plane_axes(normal: [f64; 3]) -> Option<([f64; 3], [f64; 3], [f64; 3])> {
    let z = norm3(normal)?;
    let up = if z[2].abs() < 0.9 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let x = norm3(cross3(up, z))?;
    let y = cross3(z, x);
    Some((x, y, z))
}

/// Only classify a circle/arc as an exact horizontal XY entity when its
/// normalized normal is strictly parallel to World Z (`z[0] == 0 && z[1] == 0`).
fn is_horizontal_normal(normal: [f64; 3]) -> Option<f64> {
    let z = norm3(normal)?;
    if z[0] == 0.0 && z[1] == 0.0 {
        Some(z[2])
    } else {
        None
    }
}

fn normalize_deg(deg: f64) -> f64 {
    let m = deg.rem_euclid(360.0);
    if m == 360.0 {
        0.0
    } else {
        m
    }
}

fn arc_sweep_rad(start_deg: f64, end_deg: f64) -> f64 {
    let s = normalize_deg(start_deg);
    let e = normalize_deg(end_deg);
    let mut delta = e - s;
    if delta <= 0.0 {
        delta += 360.0;
    }
    delta.to_radians()
}

fn circle_segments_for_tol(
    radius: f64,
    sweep_rad: f64,
    tol: f64,
    min_segs: usize,
) -> Result<(usize, f64), ExportError> {
    let half_angle_bound = if tol >= 2.0 * radius {
        PI
    } else {
        let cos_val = (1.0 - tol / radius).clamp(-1.0, 1.0);
        cos_val.dacos()
    };
    let mut n = if half_angle_bound <= 1e-15 {
        MAX_APPROX_POINTS
    } else {
        (sweep_rad / (2.0 * half_angle_bound)).ceil() as usize
    };
    n = n.max(min_segs).min(MAX_APPROX_POINTS);
    loop {
        let sagitta = (radius * (1.0 - (sweep_rad / (2.0 * n as f64)).dcos())).max(0.0);
        if sagitta <= tol {
            return Ok((n, sagitta));
        }
        if n >= MAX_APPROX_POINTS {
            return Err(ExportError::ToleranceNotMet);
        }
        n += 1;
    }
}

fn approx_tilted_circle_arc(
    center: [f64; 3],
    x_axis: [f64; 3],
    y_axis: [f64; 3],
    radius: f64,
    spans: &[SpanSpec],
    tol: f64,
    project_2d: bool,
) -> Result<(Vec<[f64; 3]>, f64), ExportError> {
    let ctr = project(center, project_2d);
    let max_disp = Cell::new(0.0f64);
    let (pts, dev) = approx_parametric_spans(
        |theta| {
            let (s, c) = theta.dsin_cos();
            let dx = radius * (c * x_axis[0] + s * y_axis[0]);
            let dy = radius * (c * x_axis[1] + s * y_axis[1]);
            let dz = if project_2d {
                0.0
            } else {
                radius * (c * x_axis[2] + s * y_axis[2])
            };
            let pt = [ctr[0] + dx, ctr[1] + dy, ctr[2] + dz];
            let ex = (pt[0] - ctr[0]) - dx;
            let ey = (pt[1] - ctr[1]) - dy;
            let ez = (pt[2] - ctr[2]) - dz;
            let disp = (ex * ex + ey * ey + ez * ez).sqrt();
            if !disp.is_finite() || disp > max_disp.get() {
                max_disp.set(disp);
            }
            pt
        },
        spans,
        tol,
        MAX_APPROX_POINTS,
    )?;
    let total_dev = dev + max_disp.get();
    if !total_dev.is_finite() || total_dev > tol {
        return Err(ExportError::ToleranceNotMet);
    }
    Ok((pts, total_dev))
}

struct SpanSpec {
    t0: f64,
    t1: f64,
    m2: f64,
}

type SubdivLeaf = ([f64; 3], [f64; 3], f64);

/// Adaptive subdivision of a parametric curve `eval(t)` across continuous
/// spans `spans` with rigorous 2nd-derivative upper bounds `m2` per span and
/// an explicit segment budget `max_leaves`.
///
/// On every leaf `[a, b]` of length `h = b - a`, the continuous chord-deviation
/// error is guaranteed `<= h^2 / 8 * m2 <= tol`.
fn approx_parametric_spans<F>(
    eval: F,
    spans: &[SpanSpec],
    tol: f64,
    max_leaves: usize,
) -> Result<(Vec<[f64; 3]>, f64), ExportError>
where
    F: Fn(f64) -> [f64; 3],
{
    fn dense_measured<F>(
        eval: &F,
        t0: f64,
        t1: f64,
        a: [f64; 3],
        b: [f64; 3],
    ) -> Result<f64, ExportError>
    where
        F: Fn(f64) -> [f64; 3],
    {
        let mut worst = 0.0f64;
        for k in 1..16 {
            let f = k as f64 / 16.0;
            let p = eval(t0 + (t1 - t0) * f);
            if !point_finite(p) {
                return Err(ExportError::NonFiniteCoordinate);
            }
            let d = chord_distance(a, b, p).map_err(|_| ExportError::NonFiniteCoordinate)?;
            if d > worst {
                worst = d;
            }
        }
        Ok(worst)
    }

    #[derive(Clone, Copy)]
    struct SubdivCfg {
        m2: f64,
        tol: f64,
        max_leaves: usize,
    }

    fn step<F>(
        eval: &F,
        t0: f64,
        t1: f64,
        cfg: SubdivCfg,
        depth: u32,
        leaves: &mut Vec<SubdivLeaf>,
    ) -> Result<(), ExportError>
    where
        F: Fn(f64) -> [f64; 3],
    {
        if leaves.len() >= cfg.max_leaves {
            return Err(ExportError::ToleranceNotMet);
        }
        let a = eval(t0);
        let b = eval(t1);
        if !point_finite(a) || !point_finite(b) {
            return Err(ExportError::NonFiniteCoordinate);
        }
        let h = t1 - t0;
        let cont_bound = (h * h / 8.0) * cfg.m2;
        if !cont_bound.is_finite() {
            return Err(ExportError::NonFiniteCoordinate);
        }
        let measured = dense_measured(eval, t0, t1, a, b)?;
        let leaf_bound = cont_bound.max(measured);
        if leaf_bound <= cfg.tol {
            leaves.push((a, b, leaf_bound));
            return Ok(());
        }
        if depth >= MAX_SUBDIV_DEPTH {
            return Err(ExportError::ToleranceNotMet);
        }
        let tm = 0.5 * (t0 + t1);
        if tm <= t0 || tm >= t1 {
            return Err(ExportError::ToleranceNotMet);
        }
        step(eval, t0, tm, cfg, depth + 1, leaves)?;
        step(eval, tm, t1, cfg, depth + 1, leaves)
    }

    if spans.is_empty() {
        return Err(ExportError::InvalidSpline("missing curve span"));
    }
    if max_leaves == 0 {
        return Err(ExportError::ToleranceNotMet);
    }
    let mut leaves = Vec::new();
    for sp in spans {
        if sp.t0 < sp.t1 {
            step(
                &eval,
                sp.t0,
                sp.t1,
                SubdivCfg {
                    m2: sp.m2,
                    tol,
                    max_leaves,
                },
                0,
                &mut leaves,
            )?;
        }
    }
    if leaves.is_empty() {
        return Err(ExportError::InvalidSpline("empty curve approximation"));
    }

    let mut pts = Vec::with_capacity(leaves.len() + 1);
    let mut max_dev = 0.0f64;
    for (idx, (a_p, b_p, leaf_bound)) in leaves.iter().enumerate() {
        if idx == 0 {
            pts.push(*a_p);
        }
        pts.push(*b_p);
        if *leaf_bound > max_dev {
            max_dev = *leaf_bound;
        }
    }
    Ok((pts, max_dev))
}

fn validate_spline(spline: &DxfSpline) -> Result<(), ExportError> {
    if !(1..=11).contains(&spline.degree) {
        return Err(ExportError::InvalidSpline(
            "SPLINE degree must be in 1..=11",
        ));
    }
    let cv_count = spline.control_points.len();
    if cv_count <= spline.degree {
        return Err(ExportError::InvalidSpline(
            "SPLINE requires more control points than its degree",
        ));
    }
    if i16::try_from(cv_count).is_err() {
        return Err(ExportError::LimitExceeded);
    }
    let expected_knots = cv_count
        .checked_add(spline.degree)
        .and_then(|n| n.checked_add(1))
        .ok_or(ExportError::LimitExceeded)?;
    if i16::try_from(expected_knots).is_err() {
        return Err(ExportError::LimitExceeded);
    }
    if spline.knots.len() != expected_knots {
        return Err(ExportError::InvalidSpline(
            "SPLINE knot count must equal control_points + degree + 1",
        ));
    }
    if !spline.knots.iter().all(|k| k.is_finite()) || spline.knots.windows(2).any(|w| w[0] > w[1]) {
        return Err(ExportError::InvalidSpline(
            "SPLINE knots must be finite and non-decreasing",
        ));
    }
    let t0 = spline
        .knots
        .get(spline.degree)
        .copied()
        .ok_or(ExportError::InvalidSpline("missing start knot"))?;
    let t1 = spline
        .knots
        .get(cv_count)
        .copied()
        .ok_or(ExportError::InvalidSpline("missing end knot"))?;
    if t0 >= t1 {
        return Err(ExportError::InvalidSpline(
            "SPLINE domain must be non-empty",
        ));
    }
    for pt in &spline.control_points {
        if !point_finite(*pt) {
            return Err(ExportError::NonFiniteCoordinate);
        }
    }
    if !spline.weights.is_empty() {
        if spline.weights.len() != cv_count {
            return Err(ExportError::InvalidSpline(
                "SPLINE weight count must match control point count",
            ));
        }
        if spline.weights.iter().any(|w| !w.is_finite() || *w <= 0.0) {
            return Err(ExportError::InvalidSpline(
                "SPLINE weights must be finite and positive",
            ));
        }
    }
    Ok(())
}

/// Conservative upper bound on `sup_{t in [k_d-1, k_d]} ||C''(t)||` for a single
/// openNURBS span of degree `d` (`order = d + 1`), using the convex-hull bound of
/// the 1st and 2nd derivative control polygons (shifted by the first active CV).
fn span_second_derivative_bound(
    order: usize,
    local_knots: &[f64],
    local_cvs: &[[f64; 4]],
    rational: bool,
) -> Result<f64, ExportError> {
    let d = order - 1;
    if d <= 1 {
        return Ok(0.0);
    }
    let origin = [
        local_cvs[0][0] / local_cvs[0][3],
        local_cvs[0][1] / local_cvs[0][3],
        local_cvs[0][2] / local_cvs[0][3],
    ];
    let mut w_min = f64::INFINITY;
    let mut d_max = 0.0f64;
    let mut hom = Vec::with_capacity(order);
    for cv in local_cvs {
        let w = cv[3];
        if w < w_min {
            w_min = w;
        }
        let p = [
            cv[0] / w - origin[0],
            cv[1] / w - origin[1],
            cv[2] / w - origin[2],
        ];
        let n = dot3(p, p).sqrt();
        if n > d_max {
            d_max = n;
        }
        hom.push([w * p[0], w * p[1], w * p[2], w]);
    }

    // 1st derivative homogeneous control points (count = d).
    let mut q1 = Vec::with_capacity(d);
    let mut a1_max = 0.0f64;
    let mut w1_max = 0.0f64;
    for i in 0..d {
        let dt = local_knots[i + d] - local_knots[i];
        if !dt.is_finite() || dt <= 0.0 {
            return Err(ExportError::InvalidSpline("degenerate spline knot span"));
        }
        let scale = d as f64 / dt;
        let d_hom = [
            scale * (hom[i + 1][0] - hom[i][0]),
            scale * (hom[i + 1][1] - hom[i][1]),
            scale * (hom[i + 1][2] - hom[i][2]),
            scale * (hom[i + 1][3] - hom[i][3]),
        ];
        let a_norm = dot3(
            [d_hom[0], d_hom[1], d_hom[2]],
            [d_hom[0], d_hom[1], d_hom[2]],
        )
        .sqrt();
        if a_norm > a1_max {
            a1_max = a_norm;
        }
        if d_hom[3].abs() > w1_max {
            w1_max = d_hom[3].abs();
        }
        q1.push(d_hom);
    }

    // 2nd derivative homogeneous control points (count = d - 1).
    let mut a2_max = 0.0f64;
    let mut w2_max = 0.0f64;
    for i in 0..(d - 1) {
        let dt = local_knots[i + d] - local_knots[i + 1];
        if !dt.is_finite() || dt <= 0.0 {
            return Err(ExportError::InvalidSpline("degenerate spline knot span"));
        }
        let scale = (d - 1) as f64 / dt;
        let d2 = [
            scale * (q1[i + 1][0] - q1[i][0]),
            scale * (q1[i + 1][1] - q1[i][1]),
            scale * (q1[i + 1][2] - q1[i][2]),
            scale * (q1[i + 1][3] - q1[i][3]),
        ];
        let a_norm = dot3([d2[0], d2[1], d2[2]], [d2[0], d2[1], d2[2]]).sqrt();
        if a_norm > a2_max {
            a2_max = a_norm;
        }
        if d2[3].abs() > w2_max {
            w2_max = d2[3].abs();
        }
    }

    let bound = if !rational {
        a2_max
    } else {
        let m1 = (a1_max + w1_max * d_max) / w_min;
        (a2_max + 2.0 * w1_max * m1 + w2_max * d_max) / w_min
    };
    if !bound.is_finite() {
        return Err(ExportError::NonFiniteCoordinate);
    }
    Ok(bound)
}

type PointRuns = Vec<Vec<[f64; 3]>>;

fn approximate_spline(
    spline: &DxfSpline,
    tol: f64,
    project_2d: bool,
) -> Result<(PointRuns, f64), ExportError> {
    validate_spline(spline)?;
    let order = spline.degree + 1;
    let cv_count = spline.control_points.len();
    let rational = !spline.weights.is_empty();
    let on_knots = &spline.knots[1..spline.knots.len() - 1];
    let mut cvs = Vec::with_capacity(cv_count * 4);
    let mut cv_quads = Vec::with_capacity(cv_count);
    for (i, pt) in spline.control_points.iter().enumerate() {
        let p = project(*pt, project_2d);
        let w = if rational {
            spline.weights.get(i).copied().unwrap_or(1.0)
        } else {
            1.0
        };
        let q = [p[0] * w, p[1] * w, p[2] * w, w];
        cvs.extend_from_slice(&q);
        cv_quads.push(q);
    }
    let nurbs = Nurbs::new(order, on_knots, &cvs, rational).ok_or(ExportError::InvalidSpline(
        "SPLINE is not a valid NURBS curve",
    ))?;

    // Build per-span second-derivative bounds for every non-empty openNURBS span in `0..=(cv_count - order)`.
    // Enforce MAX_APPROX_POINTS cumulatively across all spans of the spline.
    let mut runs: PointRuns = Vec::new();
    let mut max_dev = 0.0f64;
    let mut remaining_leaves = MAX_APPROX_POINTS;
    for on_span in 0..=(cv_count - order) {
        let ka = on_knots[on_span + order - 2];
        let kb = on_knots[on_span + order - 1];
        if ka < kb {
            let local_knots = &on_knots[on_span..on_span + 2 * (order - 1)];
            let local_cvs = &cv_quads[on_span..on_span + order];
            let m2 = span_second_derivative_bound(order, local_knots, local_cvs, rational)?;
            let sp = SpanSpec { t0: ka, t1: kb, m2 };
            let (span_pts, span_dev) = approx_parametric_spans(
                |t| nurbs.point_in_span(on_span, t),
                &[sp],
                tol,
                remaining_leaves,
            )?;
            remaining_leaves = remaining_leaves.saturating_sub(span_pts.len().saturating_sub(1));
            if span_dev > max_dev {
                max_dev = span_dev;
            }
            if let Some(last_run) = runs.last_mut() {
                if let (Some(&prev_end), Some(&next_start)) = (last_run.last(), span_pts.first()) {
                    if prev_end == next_start {
                        last_run.extend_from_slice(&span_pts[1..]);
                        continue;
                    }
                }
            }
            runs.push(span_pts);
        }
    }
    if runs.is_empty() {
        return Err(ExportError::InvalidSpline("empty curve approximation"));
    }
    Ok((runs, max_dev))
}

fn push_pair_bytes(
    out: &mut Vec<u8>,
    code: &[u8],
    value: &[u8],
    max_bytes: usize,
) -> Result<(), ExportError> {
    let add = code.len() + 1 + value.len() + 1;
    if out.len().saturating_add(add) > max_bytes {
        return Err(ExportError::LimitExceeded);
    }
    out.extend_from_slice(code);
    out.push(b'\n');
    out.extend_from_slice(value);
    out.push(b'\n');
    Ok(())
}

fn push_pair_str(
    out: &mut Vec<u8>,
    code: &str,
    value: &str,
    max_bytes: usize,
) -> Result<(), ExportError> {
    push_pair_bytes(out, code.as_bytes(), value.as_bytes(), max_bytes)
}

fn emit_color_codes(
    out: &mut Vec<u8>,
    color: LayerColor,
    version: DxfVersion,
    max_bytes: usize,
) -> Result<(), ExportError> {
    let (aci, exact) = color.to_aci();
    push_pair_str(out, "62", &aci.to_string(), max_bytes)?;
    if version.supports_modern_records() && !exact {
        if let Some(rgb) = color.packed_rgb() {
            push_pair_str(out, "420", &rgb.to_string(), max_bytes)?;
        }
    }
    Ok(())
}

fn write_line_entity(
    out: &mut Vec<u8>,
    layer: &[u8],
    color: LayerColor,
    p0: [f64; 3],
    p1: [f64; 3],
    version: DxfVersion,
    max_bytes: usize,
) -> Result<(), ExportError> {
    let modern = version.supports_modern_records();
    push_pair_str(out, "0", "LINE", max_bytes)?;
    if modern {
        push_pair_str(out, "100", "AcDbEntity", max_bytes)?;
    }
    push_pair_bytes(out, b"8", layer, max_bytes)?;
    emit_color_codes(out, color, version, max_bytes)?;
    if modern {
        push_pair_str(out, "100", "AcDbLine", max_bytes)?;
    }
    push_pair_str(out, "10", &format_dxf_f64(p0[0]), max_bytes)?;
    push_pair_str(out, "20", &format_dxf_f64(p0[1]), max_bytes)?;
    push_pair_str(out, "30", &format_dxf_f64(p0[2]), max_bytes)?;
    push_pair_str(out, "11", &format_dxf_f64(p1[0]), max_bytes)?;
    push_pair_str(out, "21", &format_dxf_f64(p1[1]), max_bytes)?;
    push_pair_str(out, "31", &format_dxf_f64(p1[2]), max_bytes)
}

struct EmitContext<'a> {
    scheme: SchemeOptions,
    max_bytes: usize,
    out: &'a mut Vec<u8>,
    approximations: &'a mut Vec<ApproximationRecord>,
    entity_count: &'a mut usize,
    exact_entity_count: &'a mut usize,
    approximated_count: &'a mut usize,
    max_deviation: &'a mut f64,
    skipped_empty: &'a mut usize,
    mesh_entity_count: &'a mut usize,
}

impl EmitContext<'_> {
    fn reserve_entities(&mut self, count: usize) -> Result<(), ExportError> {
        let next = self
            .entity_count
            .checked_add(count)
            .ok_or(ExportError::LimitExceeded)?;
        if next > MAX_EXPORT_ENTITIES {
            return Err(ExportError::LimitExceeded);
        }
        *self.entity_count = next;
        Ok(())
    }
}

/// Emit a polyline or exploded `LINE` segments directly into `ctx.out` under the
/// entity and byte budgets, returning `(entities_emitted, chord_segments_emitted)`.
fn emit_polyline_or_lines(
    ctx: &mut EmitContext<'_>,
    layer: &[u8],
    color: LayerColor,
    pts: &[[f64; 3]],
    closed: bool,
    dedup_closing_endpoint: bool,
    project_2d: bool,
) -> Result<(usize, usize), ExportError> {
    if pts.len() < 2 {
        return Ok((0, 0));
    }
    let version = ctx.scheme.version;
    let modern = version.supports_modern_records();
    let max_bytes = ctx.max_bytes;
    let as_lines = ctx.scheme.curve_style == CurveStyle::Lines;
    if as_lines {
        let closing = if closed {
            if let (Some(&first), Some(&last)) = (pts.first(), pts.last()) {
                let pf = project(first, project_2d);
                let pl = project(last, project_2d);
                usize::from(!dedup_closing_endpoint || pf != pl)
            } else {
                0
            }
        } else {
            0
        };
        let segs = (pts.len() - 1).saturating_add(closing);
        ctx.reserve_entities(segs)?;
        for w in pts.windows(2) {
            let p0 = project(w[0], project_2d);
            let p1 = project(w[1], project_2d);
            write_line_entity(ctx.out, layer, color, p0, p1, version, max_bytes)?;
        }
        if closing == 1 {
            if let (Some(&first), Some(&last)) = (pts.first(), pts.last()) {
                let pf = project(first, project_2d);
                let pl = project(last, project_2d);
                write_line_entity(ctx.out, layer, color, pl, pf, version, max_bytes)?;
            }
        }
        Ok((segs, segs))
    } else {
        let mut emit_len = pts.len();
        if closed && dedup_closing_endpoint && emit_len > 2 {
            if let (Some(&first), Some(&last)) = (pts.first(), pts.last()) {
                if project(first, project_2d) == project(last, project_2d) {
                    emit_len -= 1;
                }
            }
        }
        if emit_len < 2 {
            return Ok((0, 0));
        }
        ctx.reserve_entities(1)?;
        let slice = &pts[..emit_len];
        let is_3d = !project_2d && slice.iter().any(|p| p[2] != 0.0);
        let mut flags = if closed { 1 } else { 0 };
        if is_3d {
            flags |= 8;
        }
        push_pair_str(ctx.out, "0", "POLYLINE", max_bytes)?;
        if modern {
            push_pair_str(ctx.out, "100", "AcDbEntity", max_bytes)?;
        }
        push_pair_bytes(ctx.out, b"8", layer, max_bytes)?;
        emit_color_codes(ctx.out, color, version, max_bytes)?;
        if modern {
            push_pair_str(
                ctx.out,
                "100",
                if is_3d {
                    "AcDb3dPolyline"
                } else {
                    "AcDb2dPolyline"
                },
                max_bytes,
            )?;
        }
        push_pair_str(ctx.out, "66", "1", max_bytes)?;
        push_pair_str(ctx.out, "10", "0", max_bytes)?;
        push_pair_str(ctx.out, "20", "0", max_bytes)?;
        push_pair_str(ctx.out, "30", "0", max_bytes)?;
        push_pair_str(ctx.out, "70", &flags.to_string(), max_bytes)?;
        for raw_pt in slice {
            let pt = project(*raw_pt, project_2d);
            push_pair_str(ctx.out, "0", "VERTEX", max_bytes)?;
            if modern {
                push_pair_str(ctx.out, "100", "AcDbEntity", max_bytes)?;
            }
            push_pair_bytes(ctx.out, b"8", layer, max_bytes)?;
            if modern {
                push_pair_str(ctx.out, "100", "AcDbVertex", max_bytes)?;
                push_pair_str(
                    ctx.out,
                    "100",
                    if is_3d {
                        "AcDb3dPolylineVertex"
                    } else {
                        "AcDb2dVertex"
                    },
                    max_bytes,
                )?;
            }
            push_pair_str(ctx.out, "10", &format_dxf_f64(pt[0]), max_bytes)?;
            push_pair_str(ctx.out, "20", &format_dxf_f64(pt[1]), max_bytes)?;
            push_pair_str(ctx.out, "30", &format_dxf_f64(pt[2]), max_bytes)?;
            if is_3d {
                push_pair_str(ctx.out, "70", "32", max_bytes)?;
            }
        }
        push_pair_str(ctx.out, "0", "SEQEND", max_bytes)?;
        let chords = if closed { emit_len } else { emit_len - 1 };
        Ok((1, chords))
    }
}

fn export_single_curve(
    ctx: &mut EmitContext<'_>,
    object_index: usize,
    layer: &[u8],
    color: LayerColor,
    curve: &DxfCurve,
) -> Result<usize, ExportError> {
    let tol = ctx.scheme.tolerance;
    let project_2d = ctx.scheme.project_2d;
    let version = ctx.scheme.version;
    let modern = version.supports_modern_records();
    let max_bytes = ctx.max_bytes;

    match curve {
        DxfCurve::Line { start, end } => {
            if !point_finite(*start) || !point_finite(*end) {
                return Err(ExportError::NonFiniteCoordinate);
            }
            let p0 = project(*start, project_2d);
            let p1 = project(*end, project_2d);
            match ctx.scheme.curve_style {
                CurveStyle::Natural | CurveStyle::Lines => {
                    ctx.reserve_entities(1)?;
                    write_line_entity(ctx.out, layer, color, p0, p1, version, max_bytes)?;
                }
                CurveStyle::Polylines => {
                    emit_polyline_or_lines(ctx, layer, color, &[p0, p1], false, false, false)?;
                }
            }
            *ctx.exact_entity_count += 1;
            Ok(1)
        }
        DxfCurve::Polyline { points, closed } => {
            if points.len() < 2 {
                *ctx.skipped_empty += 1;
                return Ok(0);
            }
            for p in points {
                if !point_finite(*p) {
                    return Err(ExportError::NonFiniteCoordinate);
                }
            }
            let (ent_count, _chords) =
                emit_polyline_or_lines(ctx, layer, color, points, *closed, true, project_2d)?;
            if ent_count == 0 {
                *ctx.skipped_empty += 1;
            } else {
                *ctx.exact_entity_count += ent_count;
            }
            Ok(ent_count)
        }
        DxfCurve::Circle {
            center,
            normal,
            radius,
        } => {
            if !point_finite(*center) || !point_finite(*normal) {
                return Err(ExportError::NonFiniteCoordinate);
            }
            if !radius.is_finite() || *radius <= 0.0 {
                return Err(ExportError::InvalidRadius);
            }
            let Some((x_axis, y_axis, _)) = plane_axes(*normal) else {
                return Err(ExportError::InvalidNormal);
            };
            let horizontal = is_horizontal_normal(*normal).is_some();
            if ctx.scheme.curve_style == CurveStyle::Natural && horizontal {
                ctx.reserve_entities(1)?;
                let ctr = project(*center, project_2d);
                push_pair_str(ctx.out, "0", "CIRCLE", max_bytes)?;
                if modern {
                    push_pair_str(ctx.out, "100", "AcDbEntity", max_bytes)?;
                }
                push_pair_bytes(ctx.out, b"8", layer, max_bytes)?;
                emit_color_codes(ctx.out, color, version, max_bytes)?;
                if modern {
                    push_pair_str(ctx.out, "100", "AcDbCircle", max_bytes)?;
                }
                push_pair_str(ctx.out, "10", &format_dxf_f64(ctr[0]), max_bytes)?;
                push_pair_str(ctx.out, "20", &format_dxf_f64(ctr[1]), max_bytes)?;
                push_pair_str(ctx.out, "30", &format_dxf_f64(ctr[2]), max_bytes)?;
                push_pair_str(ctx.out, "40", &format_dxf_f64(*radius), max_bytes)?;
                *ctx.exact_entity_count += 1;
                return Ok(1);
            }
            if !horizontal {
                let spans = [
                    SpanSpec {
                        t0: 0.0,
                        t1: PI,
                        m2: *radius,
                    },
                    SpanSpec {
                        t0: PI,
                        t1: 2.0 * PI,
                        m2: *radius,
                    },
                ];
                let (pts, dev) = approx_tilted_circle_arc(
                    *center, x_axis, y_axis, *radius, &spans, tol, project_2d,
                )?;
                let as_lines = ctx.scheme.curve_style == CurveStyle::Lines;
                let (ent_count, chord_count) =
                    emit_polyline_or_lines(ctx, layer, color, &pts, true, true, false)?;
                *ctx.approximated_count += 1;
                if dev > *ctx.max_deviation {
                    *ctx.max_deviation = dev;
                }
                ctx.approximations.push(ApproximationRecord {
                    object_index,
                    source_kind: "TiltedCircle",
                    target_kind: if as_lines { "LINE" } else { "POLYLINE" },
                    max_deviation: dev,
                    segment_count: chord_count,
                });
                return Ok(ent_count);
            }
            let (n, sagitta) = circle_segments_for_tol(*radius, 2.0 * PI, tol, 4)?;
            let mut pts = Vec::with_capacity(n);
            let ctr = project(*center, project_2d);
            let mut max_vertex_disp = 0.0f64;
            for k in 0..n {
                let theta = 2.0 * PI * (k as f64) / (n as f64);
                let (s, c) = theta.dsin_cos();
                let rel_x = radius * c;
                let rel_y = radius * s;
                let pt = [ctr[0] + rel_x, ctr[1] + rel_y, ctr[2]];
                if !point_finite(pt) {
                    return Err(ExportError::NonFiniteCoordinate);
                }
                let disp = (pt[0] - ctr[0] - rel_x).dhypot(pt[1] - ctr[1] - rel_y);
                if !disp.is_finite() {
                    return Err(ExportError::NonFiniteCoordinate);
                }
                if disp > max_vertex_disp {
                    max_vertex_disp = disp;
                }
                pts.push(pt);
            }
            let dev = sagitta + max_vertex_disp;
            if !dev.is_finite() || dev > tol {
                return Err(ExportError::ToleranceNotMet);
            }
            let as_lines = ctx.scheme.curve_style == CurveStyle::Lines;
            let (ent_count, chord_count) =
                emit_polyline_or_lines(ctx, layer, color, &pts, true, false, false)?;
            *ctx.approximated_count += 1;
            if dev > *ctx.max_deviation {
                *ctx.max_deviation = dev;
            }
            ctx.approximations.push(ApproximationRecord {
                object_index,
                source_kind: "Circle",
                target_kind: if as_lines { "LINE" } else { "POLYLINE" },
                max_deviation: dev,
                segment_count: chord_count,
            });
            Ok(ent_count)
        }
        DxfCurve::Arc {
            center,
            normal,
            radius,
            start_deg,
            end_deg,
        } => {
            if !point_finite(*center)
                || !point_finite(*normal)
                || !start_deg.is_finite()
                || !end_deg.is_finite()
            {
                return Err(ExportError::NonFiniteCoordinate);
            }
            if !radius.is_finite() || *radius <= 0.0 {
                return Err(ExportError::InvalidRadius);
            }
            let Some((x_axis, y_axis, _)) = plane_axes(*normal) else {
                return Err(ExportError::InvalidNormal);
            };
            let horiz_z = is_horizontal_normal(*normal);
            if ctx.scheme.curve_style == CurveStyle::Natural {
                if let Some(nz) = horiz_z {
                    ctx.reserve_entities(1)?;
                    let (a0, a1) = if nz < 0.0 {
                        (normalize_deg(*end_deg), normalize_deg(*start_deg))
                    } else {
                        (normalize_deg(*start_deg), normalize_deg(*end_deg))
                    };
                    let ctr = project(*center, project_2d);
                    push_pair_str(ctx.out, "0", "ARC", max_bytes)?;
                    if modern {
                        push_pair_str(ctx.out, "100", "AcDbEntity", max_bytes)?;
                    }
                    push_pair_bytes(ctx.out, b"8", layer, max_bytes)?;
                    emit_color_codes(ctx.out, color, version, max_bytes)?;
                    if modern {
                        push_pair_str(ctx.out, "100", "AcDbCircle", max_bytes)?;
                    }
                    push_pair_str(ctx.out, "10", &format_dxf_f64(ctr[0]), max_bytes)?;
                    push_pair_str(ctx.out, "20", &format_dxf_f64(ctr[1]), max_bytes)?;
                    push_pair_str(ctx.out, "30", &format_dxf_f64(ctr[2]), max_bytes)?;
                    push_pair_str(ctx.out, "40", &format_dxf_f64(*radius), max_bytes)?;
                    if modern {
                        push_pair_str(ctx.out, "100", "AcDbArc", max_bytes)?;
                    }
                    push_pair_str(ctx.out, "50", &format_dxf_f64(a0), max_bytes)?;
                    push_pair_str(ctx.out, "51", &format_dxf_f64(a1), max_bytes)?;
                    *ctx.exact_entity_count += 1;
                    return Ok(1);
                }
            }
            if horiz_z.is_none() {
                let sweep = arc_sweep_rad(*start_deg, *end_deg);
                let a0 = normalize_deg(*start_deg).to_radians();
                let spans = [
                    SpanSpec {
                        t0: a0,
                        t1: a0 + 0.5 * sweep,
                        m2: *radius,
                    },
                    SpanSpec {
                        t0: a0 + 0.5 * sweep,
                        t1: a0 + sweep,
                        m2: *radius,
                    },
                ];
                let (pts, dev) = approx_tilted_circle_arc(
                    *center, x_axis, y_axis, *radius, &spans, tol, project_2d,
                )?;
                let as_lines = ctx.scheme.curve_style == CurveStyle::Lines;
                let (ent_count, chord_count) =
                    emit_polyline_or_lines(ctx, layer, color, &pts, false, false, false)?;
                *ctx.approximated_count += 1;
                if dev > *ctx.max_deviation {
                    *ctx.max_deviation = dev;
                }
                ctx.approximations.push(ApproximationRecord {
                    object_index,
                    source_kind: "TiltedArc",
                    target_kind: if as_lines { "LINE" } else { "POLYLINE" },
                    max_deviation: dev,
                    segment_count: chord_count,
                });
                return Ok(ent_count);
            }
            let nz = horiz_z.unwrap_or(1.0);
            let (s_deg, e_deg) = if nz < 0.0 {
                (*end_deg, *start_deg)
            } else {
                (*start_deg, *end_deg)
            };
            let sweep = arc_sweep_rad(s_deg, e_deg);
            let min_segs = if sweep > PI { 2 } else { 1 };
            let (n, sagitta) = circle_segments_for_tol(*radius, sweep, tol, min_segs)?;
            let ctr = project(*center, project_2d);
            let a0 = normalize_deg(s_deg).to_radians();
            let mut pts = Vec::with_capacity(n + 1);
            let mut max_vertex_disp = 0.0f64;
            for k in 0..=n {
                let theta = a0 + sweep * (k as f64) / (n as f64);
                let (s, c) = theta.dsin_cos();
                let rel_x = radius * c;
                let rel_y = radius * s;
                let pt = [ctr[0] + rel_x, ctr[1] + rel_y, ctr[2]];
                if !point_finite(pt) {
                    return Err(ExportError::NonFiniteCoordinate);
                }
                let disp = (pt[0] - ctr[0] - rel_x).dhypot(pt[1] - ctr[1] - rel_y);
                if !disp.is_finite() {
                    return Err(ExportError::NonFiniteCoordinate);
                }
                if disp > max_vertex_disp {
                    max_vertex_disp = disp;
                }
                pts.push(pt);
            }
            let dev = sagitta + max_vertex_disp;
            if !dev.is_finite() || dev > tol {
                return Err(ExportError::ToleranceNotMet);
            }
            let as_lines = ctx.scheme.curve_style == CurveStyle::Lines;
            let (ent_count, chord_count) =
                emit_polyline_or_lines(ctx, layer, color, &pts, false, false, false)?;
            *ctx.approximated_count += 1;
            if dev > *ctx.max_deviation {
                *ctx.max_deviation = dev;
            }
            ctx.approximations.push(ApproximationRecord {
                object_index,
                source_kind: "Arc",
                target_kind: if as_lines { "LINE" } else { "POLYLINE" },
                max_deviation: dev,
                segment_count: chord_count,
            });
            Ok(ent_count)
        }
        DxfCurve::Spline(spline) => {
            validate_spline(spline)?;
            if ctx.scheme.curve_style == CurveStyle::Natural && ctx.scheme.version.supports_spline()
            {
                ctx.reserve_entities(1)?;
                let mut flags = if spline.closed { 1 } else { 0 };
                if !spline.weights.is_empty() {
                    flags |= 4;
                }
                push_pair_str(ctx.out, "0", "SPLINE", max_bytes)?;
                if modern {
                    push_pair_str(ctx.out, "100", "AcDbEntity", max_bytes)?;
                }
                push_pair_bytes(ctx.out, b"8", layer, max_bytes)?;
                emit_color_codes(ctx.out, color, version, max_bytes)?;
                if modern {
                    push_pair_str(ctx.out, "100", "AcDbSpline", max_bytes)?;
                }
                push_pair_str(ctx.out, "70", &flags.to_string(), max_bytes)?;
                push_pair_str(ctx.out, "71", &spline.degree.to_string(), max_bytes)?;
                push_pair_str(ctx.out, "72", &spline.knots.len().to_string(), max_bytes)?;
                push_pair_str(
                    ctx.out,
                    "73",
                    &spline.control_points.len().to_string(),
                    max_bytes,
                )?;
                push_pair_str(ctx.out, "74", "0", max_bytes)?;
                for &k in &spline.knots {
                    push_pair_str(ctx.out, "40", &format_dxf_f64(k), max_bytes)?;
                }
                for pt in &spline.control_points {
                    let p = project(*pt, project_2d);
                    push_pair_str(ctx.out, "10", &format_dxf_f64(p[0]), max_bytes)?;
                    push_pair_str(ctx.out, "20", &format_dxf_f64(p[1]), max_bytes)?;
                    push_pair_str(ctx.out, "30", &format_dxf_f64(p[2]), max_bytes)?;
                }
                for &w in &spline.weights {
                    push_pair_str(ctx.out, "41", &format_dxf_f64(w), max_bytes)?;
                }
                *ctx.exact_entity_count += 1;
                return Ok(1);
            }
            let (runs, dev) = approximate_spline(spline, tol, project_2d)?;
            let as_lines = ctx.scheme.curve_style == CurveStyle::Lines;
            let single_run = runs.len() == 1;
            let mut ent_count = 0usize;
            let mut chord_count = 0usize;
            for run in runs {
                let is_closed = single_run && spline.closed;
                let (ec, cc) =
                    emit_polyline_or_lines(ctx, layer, color, &run, is_closed, true, false)?;
                ent_count += ec;
                chord_count += cc;
            }
            *ctx.approximated_count += 1;
            if dev > *ctx.max_deviation {
                *ctx.max_deviation = dev;
            }
            ctx.approximations.push(ApproximationRecord {
                object_index,
                source_kind: "Spline",
                target_kind: if as_lines { "LINE" } else { "POLYLINE" },
                max_deviation: dev,
                segment_count: chord_count,
            });
            Ok(ent_count)
        }
        DxfCurve::PolyCurve { .. } => unreachable!("PolyCurve handled iteratively"),
    }
}

/// Iteratively traverse `curve` (with bounded nesting depth) in left-to-right order.
fn export_curve(
    ctx: &mut EmitContext<'_>,
    object_index: usize,
    layer: &[u8],
    color: LayerColor,
    root: &DxfCurve,
) -> Result<usize, ExportError> {
    root.validate_depth()?;
    let mut stack = vec![root];
    let mut total = 0usize;
    while let Some(node) = stack.pop() {
        match node {
            DxfCurve::PolyCurve { segments } => {
                if segments.is_empty() {
                    *ctx.skipped_empty += 1;
                } else {
                    for seg in segments.iter().rev() {
                        stack.push(seg);
                    }
                }
            }
            leaf => {
                total += export_single_curve(ctx, object_index, layer, color, leaf)?;
            }
        }
    }
    Ok(total)
}

fn emit_mesh(
    ctx: &mut EmitContext<'_>,
    layer: &[u8],
    color: LayerColor,
    mesh: &DxfMesh,
) -> Result<(), ExportError> {
    let style = ctx.scheme.surface_style;
    let project_2d = ctx.scheme.project_2d;
    let version = ctx.scheme.version;
    let modern = version.supports_modern_records();
    let max_bytes = ctx.max_bytes;

    for v in &mesh.vertices {
        if !point_finite(*v) {
            return Err(ExportError::NonFiniteCoordinate);
        }
    }
    let v_count = mesh.vertices.len();
    for face in &mesh.faces {
        if face.len() < 3 || face.len() > 4 {
            return Err(ExportError::InvalidMesh(
                "mesh faces must be triangles or quads (3 or 4 vertices)",
            ));
        }
        for &idx in face {
            if idx >= v_count {
                return Err(ExportError::InvalidMesh(
                    "mesh face vertex index out of bounds",
                ));
            }
        }
    }
    if mesh.faces.is_empty() || v_count == 0 {
        return Ok(());
    }

    let get_v = |idx: usize| -> Result<[f64; 3], ExportError> {
        mesh.vertices
            .get(idx)
            .copied()
            .map(|p| project(p, project_2d))
            .ok_or(ExportError::InvalidMesh("mesh vertex index out of bounds"))
    };

    match style {
        SurfaceStyle::CurvesOnly => Ok(()),
        SurfaceStyle::Faces3D => {
            ctx.reserve_entities(mesh.faces.len())?;
            for face in &mesh.faces {
                let p0 = get_v(face[0])?;
                let p1 = get_v(face[1])?;
                let p2 = get_v(face[2])?;
                let p3 = if face.len() == 4 { get_v(face[3])? } else { p2 };
                push_pair_str(ctx.out, "0", "3DFACE", max_bytes)?;
                if modern {
                    push_pair_str(ctx.out, "100", "AcDbEntity", max_bytes)?;
                }
                push_pair_bytes(ctx.out, b"8", layer, max_bytes)?;
                emit_color_codes(ctx.out, color, version, max_bytes)?;
                if modern {
                    push_pair_str(ctx.out, "100", "AcDbFace", max_bytes)?;
                }
                for (i, c) in [p0, p1, p2, p3].iter().enumerate() {
                    let x_code = format!("1{i}");
                    let y_code = format!("2{i}");
                    let z_code = format!("3{i}");
                    push_pair_str(ctx.out, &x_code, &format_dxf_f64(c[0]), max_bytes)?;
                    push_pair_str(ctx.out, &y_code, &format_dxf_f64(c[1]), max_bytes)?;
                    push_pair_str(ctx.out, &z_code, &format_dxf_f64(c[2]), max_bytes)?;
                }
                *ctx.mesh_entity_count += 1;
            }
            Ok(())
        }
        SurfaceStyle::Polyface => {
            if i16::try_from(v_count).is_err() || i16::try_from(mesh.faces.len()).is_err() {
                return Err(ExportError::LimitExceeded);
            }
            let to_one_based = |idx: usize| -> Result<i16, ExportError> {
                idx.checked_add(1)
                    .and_then(|n| i16::try_from(n).ok())
                    .ok_or(ExportError::LimitExceeded)
            };
            let mut packed_faces = Vec::with_capacity(mesh.faces.len());
            for face in &mesh.faces {
                let i0 = to_one_based(face[0])?;
                let i1 = to_one_based(face[1])?;
                let i2 = to_one_based(face[2])?;
                let i3 = if face.len() == 4 {
                    to_one_based(face[3])?
                } else {
                    0
                };
                packed_faces.push([i0, i1, i2, i3]);
            }
            ctx.reserve_entities(1)?;
            push_pair_str(ctx.out, "0", "POLYLINE", max_bytes)?;
            if modern {
                push_pair_str(ctx.out, "100", "AcDbEntity", max_bytes)?;
            }
            push_pair_bytes(ctx.out, b"8", layer, max_bytes)?;
            emit_color_codes(ctx.out, color, version, max_bytes)?;
            if modern {
                push_pair_str(ctx.out, "100", "AcDbPolyFaceMesh", max_bytes)?;
            }
            push_pair_str(ctx.out, "66", "1", max_bytes)?;
            push_pair_str(ctx.out, "10", "0", max_bytes)?;
            push_pair_str(ctx.out, "20", "0", max_bytes)?;
            push_pair_str(ctx.out, "30", "0", max_bytes)?;
            push_pair_str(ctx.out, "70", "64", max_bytes)?;
            push_pair_str(ctx.out, "71", &v_count.to_string(), max_bytes)?;
            push_pair_str(ctx.out, "72", &packed_faces.len().to_string(), max_bytes)?;
            for raw_v in &mesh.vertices {
                let v = project(*raw_v, project_2d);
                push_pair_str(ctx.out, "0", "VERTEX", max_bytes)?;
                if modern {
                    push_pair_str(ctx.out, "100", "AcDbEntity", max_bytes)?;
                }
                push_pair_bytes(ctx.out, b"8", layer, max_bytes)?;
                if modern {
                    push_pair_str(ctx.out, "100", "AcDbVertex", max_bytes)?;
                    push_pair_str(ctx.out, "100", "AcDbPolyFaceMeshVertex", max_bytes)?;
                }
                push_pair_str(ctx.out, "10", &format_dxf_f64(v[0]), max_bytes)?;
                push_pair_str(ctx.out, "20", &format_dxf_f64(v[1]), max_bytes)?;
                push_pair_str(ctx.out, "30", &format_dxf_f64(v[2]), max_bytes)?;
                push_pair_str(ctx.out, "70", "192", max_bytes)?;
            }
            for f in &packed_faces {
                push_pair_str(ctx.out, "0", "VERTEX", max_bytes)?;
                if modern {
                    push_pair_str(ctx.out, "100", "AcDbEntity", max_bytes)?;
                }
                push_pair_bytes(ctx.out, b"8", layer, max_bytes)?;
                if modern {
                    push_pair_str(ctx.out, "100", "AcDbFaceRecord", max_bytes)?;
                }
                push_pair_str(ctx.out, "10", "0", max_bytes)?;
                push_pair_str(ctx.out, "20", "0", max_bytes)?;
                push_pair_str(ctx.out, "30", "0", max_bytes)?;
                push_pair_str(ctx.out, "70", "128", max_bytes)?;
                push_pair_str(ctx.out, "71", &f[0].to_string(), max_bytes)?;
                push_pair_str(ctx.out, "72", &f[1].to_string(), max_bytes)?;
                push_pair_str(ctx.out, "73", &f[2].to_string(), max_bytes)?;
                if f[3] != 0 {
                    push_pair_str(ctx.out, "74", &f[3].to_string(), max_bytes)?;
                }
            }
            push_pair_str(ctx.out, "0", "SEQEND", max_bytes)?;
            *ctx.mesh_entity_count += 1;
            Ok(())
        }
    }
}

/// Export objects to ASCII DXF bytes with default [`MAX_EXPORT_BYTES`] limit.
pub fn export_dxf(input: &DxfExportInput) -> Result<DxfExportReport, ExportError> {
    let refs: Vec<&DxfExportObject> = input.objects.iter().collect();
    export_dxf_refs_bounded(&input.layers, &refs, input.scheme, MAX_EXPORT_BYTES)
}

/// Export objects to ASCII DXF bytes, enforcing `max_output_bytes` during serialization.
pub fn export_dxf_bounded(
    input: &DxfExportInput,
    max_output_bytes: usize,
) -> Result<DxfExportReport, ExportError> {
    let refs: Vec<&DxfExportObject> = input.objects.iter().collect();
    export_dxf_refs_bounded(&input.layers, &refs, input.scheme, max_output_bytes)
}

/// Borrowed-slice export entry point: validates and streams DXF bytes directly
/// under `max_output_bytes` without cloning object geometries or staging an
/// unbounded intermediate entity vector.
pub fn export_dxf_refs_bounded(
    layers: &[DxfLayer],
    objects: &[&DxfExportObject],
    scheme: SchemeOptions,
    max_output_bytes: usize,
) -> Result<DxfExportReport, ExportError> {
    let max_bytes = max_output_bytes.min(MAX_EXPORT_BYTES);
    if !scheme.tolerance.is_finite() || scheme.tolerance <= 0.0 {
        return Err(ExportError::InvalidTolerance);
    }
    if objects.len() > MAX_EXPORT_OBJECTS || layers.len() > MAX_EXPORT_OBJECTS {
        return Err(ExportError::LimitExceeded);
    }

    let version = scheme.version;
    let mut layer_names: Vec<Vec<u8>> = Vec::new();
    let mut layer_colors: Vec<LayerColor> = Vec::new();
    let mut layer_index: HashMap<String, usize> = HashMap::new();

    for layer in layers {
        let encoded = encode_layer_name(&layer.name, version)?;
        let key = layer.name.to_lowercase();
        if let Some(&idx) = layer_index.get(&key) {
            if let Some(slot) = layer_colors.get_mut(idx) {
                *slot = layer.color;
            }
        } else {
            layer_index.insert(key, layer_names.len());
            layer_names.push(encoded);
            layer_colors.push(layer.color);
        }
    }

    let skip_meshes = scheme.curves_only || scheme.surface_style == SurfaceStyle::CurvesOnly;
    let mut obj_layer_ids = Vec::with_capacity(objects.len());
    for obj in objects {
        if skip_meshes && matches!(obj.geometry, DxfGeometry::SurfaceMesh(_)) {
            obj_layer_ids.push(0usize);
            continue;
        }
        let key = obj.layer.to_lowercase();
        let lid = if let Some(&idx) = layer_index.get(&key) {
            idx
        } else {
            let encoded = encode_layer_name(&obj.layer, version)?;
            let idx = layer_names.len();
            layer_index.insert(key, idx);
            layer_names.push(encoded);
            layer_colors.push(LayerColor::Aci(7));
            idx
        };
        obj_layer_ids.push(lid);
    }

    if layer_names.is_empty() {
        layer_names.push(b"0".to_vec());
        layer_colors.push(LayerColor::Aci(7));
    }
    if i16::try_from(layer_names.len()).is_err() {
        return Err(ExportError::LimitExceeded);
    }

    let (insunits, measurement) = scheme.unit.dxf_codes();
    let modern = version.supports_modern_records();
    let mut out = Vec::with_capacity(512usize.min(max_bytes));

    // HEADER
    push_pair_str(&mut out, "0", "SECTION", max_bytes)?;
    push_pair_str(&mut out, "2", "HEADER", max_bytes)?;
    push_pair_str(&mut out, "9", "$ACADVER", max_bytes)?;
    push_pair_str(&mut out, "1", version.acad_ver(), max_bytes)?;
    push_pair_str(&mut out, "9", "$INSUNITS", max_bytes)?;
    push_pair_str(&mut out, "70", &insunits.to_string(), max_bytes)?;
    if let Some(meas) = measurement {
        push_pair_str(&mut out, "9", "$MEASUREMENT", max_bytes)?;
        push_pair_str(&mut out, "70", &meas.to_string(), max_bytes)?;
    }
    push_pair_str(&mut out, "0", "ENDSEC", max_bytes)?;

    // TABLES -> LAYER
    push_pair_str(&mut out, "0", "SECTION", max_bytes)?;
    push_pair_str(&mut out, "2", "TABLES", max_bytes)?;
    push_pair_str(&mut out, "0", "TABLE", max_bytes)?;
    push_pair_str(&mut out, "2", "LAYER", max_bytes)?;
    if modern {
        push_pair_str(&mut out, "5", "2", max_bytes)?;
        push_pair_str(&mut out, "100", "AcDbSymbolTable", max_bytes)?;
    }
    push_pair_str(&mut out, "70", &layer_names.len().to_string(), max_bytes)?;
    for (idx, (name_bytes, color)) in layer_names
        .iter()
        .zip(layer_colors.iter().copied())
        .enumerate()
    {
        push_pair_str(&mut out, "0", "LAYER", max_bytes)?;
        if modern {
            push_pair_str(&mut out, "5", &format!("{:X}", 16 + idx), max_bytes)?;
            push_pair_str(&mut out, "100", "AcDbSymbolTableRecord", max_bytes)?;
            push_pair_str(&mut out, "100", "AcDbLayerTableRecord", max_bytes)?;
        }
        push_pair_bytes(&mut out, b"2", name_bytes, max_bytes)?;
        push_pair_str(&mut out, "70", "0", max_bytes)?;
        emit_color_codes(&mut out, color, version, max_bytes)?;
        push_pair_str(&mut out, "6", "CONTINUOUS", max_bytes)?;
    }
    push_pair_str(&mut out, "0", "ENDTAB", max_bytes)?;
    push_pair_str(&mut out, "0", "ENDSEC", max_bytes)?;

    // ENTITIES (streamed directly into `out` under `max_bytes`)
    push_pair_str(&mut out, "0", "SECTION", max_bytes)?;
    push_pair_str(&mut out, "2", "ENTITIES", max_bytes)?;

    let mut approximations = Vec::new();
    let mut entity_count = 0usize;
    let mut exact_entity_count = 0usize;
    let mut approximated_count = 0usize;
    let mut max_deviation = 0.0f64;
    let mut skipped_non_curves = 0usize;
    let mut skipped_empty = 0usize;
    let mut mesh_entity_count = 0usize;

    for (obj_idx, (obj, &lid)) in objects.iter().zip(obj_layer_ids.iter()).enumerate() {
        let layer_bytes = layer_names.get(lid).map(Vec::as_slice).unwrap_or(b"0");
        let layer_color = layer_colors.get(lid).copied().unwrap_or(LayerColor::Aci(7));
        let ent_color = obj.color.unwrap_or(layer_color);

        match &obj.geometry {
            DxfGeometry::Curve(curve) => {
                let mut ctx = EmitContext {
                    scheme,
                    max_bytes,
                    out: &mut out,
                    approximations: &mut approximations,
                    entity_count: &mut entity_count,
                    exact_entity_count: &mut exact_entity_count,
                    approximated_count: &mut approximated_count,
                    max_deviation: &mut max_deviation,
                    skipped_empty: &mut skipped_empty,
                    mesh_entity_count: &mut mesh_entity_count,
                };
                export_curve(&mut ctx, obj_idx, layer_bytes, ent_color, curve)?;
            }
            DxfGeometry::SurfaceMesh(mesh) => {
                if scheme.curves_only || scheme.surface_style == SurfaceStyle::CurvesOnly {
                    skipped_non_curves += 1;
                } else {
                    let mut ctx = EmitContext {
                        scheme,
                        max_bytes,
                        out: &mut out,
                        approximations: &mut approximations,
                        entity_count: &mut entity_count,
                        exact_entity_count: &mut exact_entity_count,
                        approximated_count: &mut approximated_count,
                        max_deviation: &mut max_deviation,
                        skipped_empty: &mut skipped_empty,
                        mesh_entity_count: &mut mesh_entity_count,
                    };
                    emit_mesh(&mut ctx, layer_bytes, ent_color, mesh)?;
                }
            }
        }
    }

    push_pair_str(&mut out, "0", "ENDSEC", max_bytes)?;
    push_pair_str(&mut out, "0", "EOF", max_bytes)?;

    Ok(DxfExportReport {
        dxf_bytes: out,
        version,
        scheme: scheme.scheme,
        unit: scheme.unit,
        insunits,
        entity_count,
        exact_entity_count,
        approximated_count,
        max_deviation,
        approximations,
        skipped_non_curves,
        skipped_empty,
        mesh_entity_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheme_and_version_parsers_cover_all_supported_presets() {
        for (label, ver) in [
            ("R12", DxfVersion::R12),
            ("AC1009", DxfVersion::R12),
            ("2007", DxfVersion::R2007),
            ("R2010", DxfVersion::R2010),
            ("2013", DxfVersion::R2013),
            ("2018", DxfVersion::R2018),
        ] {
            assert_eq!(DxfVersion::parse(label), Some(ver));
        }
        assert_eq!(
            ExportScheme::parse("CAM Metric"),
            Some(ExportScheme::CamMetric)
        );
        assert_eq!(
            ExportScheme::parse("cam_imperial"),
            Some(ExportScheme::CamImperial)
        );
    }

    #[test]
    fn invalid_tolerance_and_bad_layer_names_are_refused() {
        let input = DxfExportInput {
            layers: vec![],
            objects: vec![],
            scheme: SchemeOptions {
                tolerance: 0.0,
                ..SchemeOptions::default()
            },
        };
        assert_eq!(export_dxf(&input), Err(ExportError::InvalidTolerance));

        let bad_layer = DxfExportInput {
            layers: vec![DxfLayer {
                name: "bad\nlayer".to_string(),
                color: LayerColor::Aci(1),
            }],
            objects: vec![],
            scheme: SchemeOptions::default(),
        };
        assert_eq!(export_dxf(&bad_layer), Err(ExportError::InvalidLayerName));

        // Non-Latin1 layer name rejected under R12, accepted under R2010.
        let non_latin1 = DxfExportInput {
            layers: vec![DxfLayer {
                name: "Cut☃".to_string(),
                color: LayerColor::Aci(1),
            }],
            objects: vec![],
            scheme: ExportScheme::R12Natural.options(),
        };
        assert_eq!(export_dxf(&non_latin1), Err(ExportError::InvalidLayerName));
        assert!(export_dxf(&DxfExportInput {
            scheme: ExportScheme::R2010Natural.options(),
            ..non_latin1
        })
        .is_ok());
    }

    #[test]
    fn narrow_spline_excursion_and_impossible_tolerance_and_deep_polycurve_behave_safely() {
        let narrow = DxfSpline {
            degree: 1,
            knots: vec![0.0, 0.0, 0.02, 0.03, 0.04, 1.0, 1.0],
            control_points: vec![
                [0.0, 0.0, 0.0],
                [0.02, 0.0, 0.0],
                [0.03, 1.0, 0.0],
                [0.04, 0.0, 0.0],
                [1.0, 0.0, 0.0],
            ],
            weights: vec![],
            closed: false,
        };
        let report = export_dxf(&DxfExportInput {
            layers: vec![],
            objects: vec![DxfExportObject {
                layer: "0".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::Spline(narrow)),
            }],
            scheme: ExportScheme::R12Natural.options(),
        })
        .unwrap();
        let text = std::str::from_utf8(&report.dxf_bytes).unwrap();
        assert!(
            text.contains("0.03\n20\n1\n"),
            "peak at t=0.03 must be preserved"
        );
        assert!(report.max_deviation <= 0.01);

        // Cubic span with max deviation 4/27 (~0.148148) at t=1/3 must NOT be accepted at tol=0.148.
        let cubic = DxfSpline::from_cubic_bezier_chain(
            vec![
                [0.0, 0.0, 0.0],
                [1.0 / 3.0, 1.0 / 3.0, 0.0],
                [2.0 / 3.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
            ],
            false,
        )
        .unwrap();
        let cubic_report = export_dxf(&DxfExportInput {
            layers: vec![],
            objects: vec![DxfExportObject {
                layer: "0".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::Spline(cubic)),
            }],
            scheme: SchemeOptions {
                tolerance: 0.148,
                ..ExportScheme::R12Natural.options()
            },
        })
        .unwrap();
        assert!(cubic_report.approximations[0].segment_count >= 2);
        assert!(cubic_report.max_deviation <= 0.148);

        // Impossible tolerance returns ToleranceNotMet.
        let impossible = export_dxf(&DxfExportInput {
            layers: vec![],
            objects: vec![DxfExportObject {
                layer: "0".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::circle_xy([0.0, 0.0, 0.0], 1.0)),
            }],
            scheme: SchemeOptions {
                tolerance: 1e-12,
                ..ExportScheme::R12Lines.options()
            },
        });
        assert_eq!(impossible, Err(ExportError::ToleranceNotMet));

        // Large-center circle whose vertices collapse in f64 precision returns ToleranceNotMet.
        let precision_loss = export_dxf(&DxfExportInput {
            layers: vec![],
            objects: vec![DxfExportObject {
                layer: "0".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::circle_xy([1e16, 1e16, 0.0], 1.0)),
            }],
            scheme: ExportScheme::R12Lines.options(),
        });
        assert_eq!(precision_loss, Err(ExportError::ToleranceNotMet));

        // Slightly tilted circle with huge radius is NOT treated as exact horizontal.
        let tilted_huge = export_dxf(&DxfExportInput {
            layers: vec![],
            objects: vec![DxfExportObject {
                layer: "0".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::Circle {
                    center: [0.0, 0.0, 0.0],
                    normal: [1e-6, 0.0, 1.0],
                    radius: 1e6,
                }),
            }],
            scheme: ExportScheme::R12Natural.options(),
        })
        .unwrap();
        assert_eq!(tilted_huge.approximated_count, 1);
        assert_eq!(tilted_huge.exact_entity_count, 0);

        // Deep PolyCurve drops iteratively without stack overflow and returns PolyCurveTooDeep.
        let mut deep = DxfCurve::PolyCurve { segments: vec![] };
        for _ in 0..2000 {
            deep = DxfCurve::PolyCurve {
                segments: vec![deep],
            };
        }
        let deep_res = export_dxf(&DxfExportInput {
            layers: vec![],
            objects: vec![DxfExportObject {
                layer: "0".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(deep),
            }],
            scheme: ExportScheme::R12Natural.options(),
        });
        assert_eq!(deep_res, Err(ExportError::PolyCurveTooDeep));

        // Small byte budget rejects cleanly without staging huge outputs.
        let tiny_budget = export_dxf_bounded(
            &DxfExportInput {
                layers: vec![],
                objects: vec![DxfExportObject {
                    layer: "0".to_string(),
                    color: None,
                    geometry: DxfGeometry::Curve(DxfCurve::Polyline {
                        points: (0..1000).map(|i| [i as f64, 0.0, 0.0]).collect(),
                        closed: false,
                    }),
                }],
                scheme: ExportScheme::R12Lines.options(),
            },
            1024,
        );
        assert_eq!(tiny_budget, Err(ExportError::LimitExceeded));

        // Discontinuous degree-1 spline splits into two runs without bridging gap.
        let discont = DxfSpline {
            degree: 1,
            knots: vec![0.0, 0.0, 0.5, 0.5, 1.0, 1.0],
            control_points: vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [10.0, 0.0, 0.0],
                [11.0, 0.0, 0.0],
            ],
            weights: vec![],
            closed: false,
        };
        let discont_rep = export_dxf(&DxfExportInput {
            layers: vec![],
            objects: vec![DxfExportObject {
                layer: "CUT_1".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::Spline(discont)),
            }],
            scheme: ExportScheme::R12Natural.options(),
        })
        .unwrap();
        assert_eq!(discont_rep.entity_count, 2);

        // `=` disallowed in DXF layer names; skipped mesh layer does not fail CAM export.
        let eq_layer = export_dxf(&DxfExportInput {
            layers: vec![DxfLayer {
                name: "CUT=1".to_string(),
                color: LayerColor::Aci(1),
            }],
            objects: vec![],
            scheme: ExportScheme::R12Natural.options(),
        });
        assert_eq!(eq_layer, Err(ExportError::InvalidLayerName));

        let cam_skip_mesh_layer = export_dxf(&DxfExportInput {
            layers: vec![],
            objects: vec![
                DxfExportObject {
                    layer: "0".to_string(),
                    color: None,
                    geometry: DxfGeometry::Curve(DxfCurve::Line {
                        start: [0.0, 0.0, 0.0],
                        end: [1.0, 0.0, 0.0],
                    }),
                },
                DxfExportObject {
                    layer: "Cut☃".to_string(),
                    color: None,
                    geometry: DxfGeometry::SurfaceMesh(DxfMesh {
                        vertices: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                        faces: vec![vec![0, 1, 2]],
                    }),
                },
            ],
            scheme: ExportScheme::CamMetric.options(),
        })
        .unwrap();
        assert_eq!(cam_skip_mesh_layer.skipped_non_curves, 1);
        assert_eq!(cam_skip_mesh_layer.entity_count, 1);

        // Far-origin arc endpoint displacement rejected while origin arc passes.
        let far_arc = export_dxf(&DxfExportInput {
            layers: vec![],
            objects: vec![DxfExportObject {
                layer: "0".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::arc_xy([1e16, 0.0, 0.0], 1.0, 80.0, 100.0)),
            }],
            scheme: SchemeOptions {
                tolerance: 0.04,
                ..ExportScheme::R12Lines.options()
            },
        });
        assert_eq!(far_arc, Err(ExportError::ToleranceNotMet));
        assert!(export_dxf(&DxfExportInput {
            layers: vec![],
            objects: vec![DxfExportObject {
                layer: "0".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::arc_xy([0.0, 0.0, 0.0], 1.0, 80.0, 100.0)),
            }],
            scheme: SchemeOptions {
                tolerance: 0.04,
                ..ExportScheme::R12Lines.options()
            },
        })
        .is_ok());

        // Scaled finite normals ([0,0,1e-20], [0,0,1e200]) normalize without rejection.
        for nz in [1e-20, 1e200] {
            let scaled = export_dxf(&DxfExportInput {
                layers: vec![],
                objects: vec![DxfExportObject {
                    layer: "0".to_string(),
                    color: None,
                    geometry: DxfGeometry::Curve(DxfCurve::Circle {
                        center: [0.0, 0.0, 0.0],
                        normal: [0.0, 0.0, nz],
                        radius: 2.0,
                    }),
                }],
                scheme: ExportScheme::R12Natural.options(),
            })
            .unwrap();
            assert_eq!(scaled.exact_entity_count, 1);
            assert_eq!(scaled.max_deviation, 0.0);
        }

        // Far-origin tilted circle refuses rather than under-reporting world rounding error.
        let tilted_far = export_dxf(&DxfExportInput {
            layers: vec![],
            objects: vec![DxfExportObject {
                layer: "0".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::Circle {
                    center: [0.0, 1e16, 0.0],
                    normal: [1.0, 0.0, 0.0],
                    radius: 1.0,
                }),
            }],
            scheme: SchemeOptions {
                tolerance: 0.01,
                ..ExportScheme::R12Lines.options()
            },
        });
        assert_eq!(tilted_far, Err(ExportError::ToleranceNotMet));

        // R12 rejects 32-char layer names while accepting 31-char names; R2007 accepts 32-char.
        let name31 = "L".repeat(31);
        let name32 = "L".repeat(32);
        assert!(export_dxf(&DxfExportInput {
            layers: vec![DxfLayer {
                name: name31,
                color: LayerColor::Aci(1),
            }],
            objects: vec![],
            scheme: ExportScheme::R12Natural.options(),
        })
        .is_ok());
        assert_eq!(
            export_dxf(&DxfExportInput {
                layers: vec![DxfLayer {
                    name: name32.clone(),
                    color: LayerColor::Aci(1),
                }],
                objects: vec![],
                scheme: ExportScheme::R12Natural.options(),
            }),
            Err(ExportError::InvalidLayerName)
        );
        assert!(export_dxf(&DxfExportInput {
            layers: vec![DxfLayer {
                name: name32,
                color: LayerColor::Aci(1),
            }],
            objects: vec![],
            scheme: ExportScheme::R2007Natural.options(),
        })
        .is_ok());

        // Case-insensitive DXF layer identity merges "Cut" and "cut" into one LAYER record.
        let ci_rep = export_dxf(&DxfExportInput {
            layers: vec![DxfLayer {
                name: "Cut".to_string(),
                color: LayerColor::Aci(3),
            }],
            objects: vec![DxfExportObject {
                layer: "cut".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::Line {
                    start: [0.0, 0.0, 0.0],
                    end: [1.0, 0.0, 0.0],
                }),
            }],
            scheme: ExportScheme::R12Natural.options(),
        })
        .unwrap();
        let ci_text = std::str::from_utf8(&ci_rep.dxf_bytes).unwrap();
        assert_eq!(ci_text.matches("\n0\nLAYER\n").count(), 1);
    }

    #[test]
    fn spline_point_budget_discontinuous_spans_and_distinct_polyline_corners() {
        // Multi-span spline enforces MAX_APPROX_POINTS cumulatively across spans.
        let spans = 200usize;
        let mut knots = vec![0.0, 0.0, 0.0, 0.0];
        for i in 1..spans {
            knots.push(i as f64);
        }
        knots.extend([spans as f64; 4]);
        let cvs = (0..(spans + 3))
            .map(|i| {
                let y = if i % 2 == 0 { 0.0 } else { 1.0 };
                [i as f64, y, 0.0]
            })
            .collect();
        let many_span_spline = DxfSpline {
            degree: 3,
            knots,
            control_points: cvs,
            weights: vec![],
            closed: false,
        };
        assert_eq!(
            export_dxf(&DxfExportInput {
                layers: vec![],
                objects: vec![DxfExportObject {
                    layer: "0".to_string(),
                    color: None,
                    geometry: DxfGeometry::Curve(DxfCurve::Spline(many_span_spline)),
                }],
                scheme: SchemeOptions {
                    tolerance: 1e-8,
                    ..ExportScheme::R12Natural.options()
                },
            }),
            Err(ExportError::ToleranceNotMet)
        );

        // Degree-1 spline with small 5e-13 jump keeps separate runs instead of merging across gap.
        let small_gap = DxfSpline {
            degree: 1,
            knots: vec![0.0, 0.0, 0.5, 0.5, 1.0, 1.0],
            control_points: vec![
                [-1.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
                [0.0, 5e-13, 0.0],
                [1.0, 5e-13, 0.0],
            ],
            weights: vec![],
            closed: false,
        };
        let gap_rep = export_dxf(&DxfExportInput {
            layers: vec![],
            objects: vec![DxfExportObject {
                layer: "0".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::Spline(small_gap)),
            }],
            scheme: SchemeOptions {
                tolerance: 1e-14,
                ..ExportScheme::R12Natural.options()
            },
        })
        .unwrap();
        assert_eq!(gap_rep.entity_count, 2);

        // Closed polyline with distinct 5e-13 endpoint preserves all 3 vertices.
        let tri_rep = export_dxf(&DxfExportInput {
            layers: vec![],
            objects: vec![DxfExportObject {
                layer: "0".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::Polyline {
                    points: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 5e-13, 0.0]],
                    closed: true,
                }),
            }],
            scheme: ExportScheme::R12Lines.options(),
        })
        .unwrap();
        assert_eq!(tri_rep.entity_count, 3);
    }
}
