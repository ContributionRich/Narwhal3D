//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Clean-room Wavefront OBJ and MTL exporter with Mesh and exact NURBS modes.
//!
//! Supports:
//! - `GeometryMode::Mesh` (export meshes and chordal-tolerance tessellation of exact NURBS)
//! - `GeometryMode::Nurbs` (exact Wavefront OBJ `cstype`/`deg`/`v`/`parm`/`surf`/`curv`/`curv2`/`trim`/`end`)
//! - `TrimMode::Polylines` vs `TrimMode::Curves` for NURBS surface trims
//! - `LineEndings::Lf` vs `LineEndings::CrLf`
//! - `significant_digits` (`1..=16`) clean floating-point formatting
//! - `export_mtl` (deduplicated `.mtl` material per distinct object color + `mtllib`/`usemtl`)
//! - `map_z_to_y` right-handed axis conversion `(x, y, z) -> (x, z, -y)`
//! - `NamingMode` (`ObjectNames`, `LayerNames`, `Both`, `None`) for `o` and `g` directives
//! - `PolylineStyle` (`Line` `l` vs `Curve` degree-1 `curv`)
//! - `weld_vertices` coincident-vertex deduplication with index remapping

use crate::detmath::DetMath;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::hash::{BuildHasherDefault, Hasher};

/// Maximum number of export objects in one export job.
pub const MAX_EXPORT_OBJECTS: usize = 65_536;
/// Maximum number of vertices in a single mesh object.
pub const MAX_MESH_VERTICES: usize = 1 << 22;
/// Maximum number of faces in a single mesh object.
pub const MAX_MESH_FACES: usize = 1 << 22;
/// Maximum number of control points in a single NURBS curve or surface.
pub const MAX_NURBS_CVS: usize = 1 << 20;
/// Maximum NURBS degree supported by the exporter.
pub const MAX_NURBS_DEGREE: usize = 31;
/// Maximum tessellation subdivisions per parameter axis in `Mesh` mode.
pub const MAX_TESS_STEPS_PER_AXIS: usize = 128;
/// Coincident-vertex welding tolerance (matches `weld::PROXY_WELD_TOL`).
const WELD_COINCIDENCE_TOL: f64 = 1e-7;

/// Geometry output mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GeometryMode {
    #[default]
    Mesh,
    Nurbs,
}

/// Surface trim output mode in `Nurbs` mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TrimMode {
    Polylines,
    #[default]
    Curves,
}

/// Output line endings for `.obj` and `.mtl`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LineEndings {
    #[default]
    Lf,
    CrLf,
}

impl LineEndings {
    /// Returns the line terminator string.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
        }
    }
}

/// Object and layer naming directive mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NamingMode {
    #[default]
    ObjectNames,
    LayerNames,
    Both,
    None,
}

/// Polyline encoding mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PolylineStyle {
    #[default]
    Line,
    Curve,
}

/// RGB diffuse color in normalized `[0.0, 1.0]` components.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjColor {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

impl ObjColor {
    /// Constructs a color from 8-bit sRGB channel values.
    pub fn from_rgb_u8(r: u8, g: u8, b: u8) -> Self {
        Self {
            r: f64::from(r) / 255.0,
            g: f64::from(g) / 255.0,
            b: f64::from(b) / 255.0,
        }
    }

    fn validate(self) -> Result<(), ObjExportError> {
        for c in [self.r, self.g, self.b] {
            if !c.is_finite() || !(0.0..=1.0).contains(&c) {
                return Err(ObjExportError::InvalidGeometry(
                    "material color components must be finite within 0.0..=1.0".to_string(),
                ));
            }
        }
        Ok(())
    }

    fn key(self) -> [u64; 3] {
        [
            canonical_zero(self.r).to_bits(),
            canonical_zero(self.g).to_bits(),
            canonical_zero(self.b).to_bits(),
        ]
    }
}

/// Options controlling Wavefront OBJ / MTL export.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjExportOptions {
    pub geometry_mode: GeometryMode,
    pub trim_mode: TrimMode,
    pub line_endings: LineEndings,
    pub significant_digits: u8,
    pub export_mtl: bool,
    pub map_z_to_y: bool,
    pub naming_mode: NamingMode,
    pub polyline_style: PolylineStyle,
    pub weld_vertices: bool,
    pub mesh_tolerance: f64,
    pub mesh_angle_deg: f64,
    pub mtl_filename: Option<String>,
}

impl Default for ObjExportOptions {
    fn default() -> Self {
        Self {
            geometry_mode: GeometryMode::Mesh,
            trim_mode: TrimMode::Curves,
            line_endings: LineEndings::Lf,
            significant_digits: 6,
            export_mtl: true,
            map_z_to_y: false,
            naming_mode: NamingMode::ObjectNames,
            polyline_style: PolylineStyle::Line,
            weld_vertices: true,
            mesh_tolerance: 0.01,
            mesh_angle_deg: 15.0,
            mtl_filename: None,
        }
    }
}

impl ObjExportOptions {
    /// Validates all numeric bounds and filename constraints.
    pub fn validate(&self) -> Result<(), ObjExportError> {
        if !(1..=16).contains(&self.significant_digits) {
            return Err(ObjExportError::InvalidOptions(
                "significant_digits must be in 1..=16".to_string(),
            ));
        }
        if !self.mesh_tolerance.is_finite() || self.mesh_tolerance <= 0.0 {
            return Err(ObjExportError::InvalidOptions(
                "mesh_tolerance must be finite and greater than zero".to_string(),
            ));
        }
        if !self.mesh_angle_deg.is_finite()
            || self.mesh_angle_deg <= 0.0
            || self.mesh_angle_deg > 180.0
        {
            return Err(ObjExportError::InvalidOptions(
                "mesh_angle_deg must be finite in (0.0, 180.0]".to_string(),
            ));
        }
        if let Some(name) = &self.mtl_filename {
            let trimmed = name.trim();
            if trimmed.is_empty()
                || trimmed.chars().any(char::is_whitespace)
                || trimmed.contains(['\r', '\n', '\0', '/', '\\'])
                || trimmed.contains("..")
                || trimmed.len() > 4096
            {
                return Err(ObjExportError::InvalidOptions(
                    "mtl_filename must be a non-empty single-token relative filename".to_string(),
                ));
            }
            if trimmed.to_ascii_lowercase().ends_with(".obj") {
                return Err(ObjExportError::InvalidOptions(
                    "mtl_filename must not use the .obj extension".to_string(),
                ));
            }
        }
        Ok(())
    }
}

/// Polygon mesh data (`v` and `f`).
#[derive(Clone, Debug, PartialEq)]
pub struct MeshData {
    pub vertices: Vec<[f64; 3]>,
    pub faces: Vec<Vec<usize>>,
}

/// Polyline curve data.
#[derive(Clone, Debug, PartialEq)]
pub struct PolylineData {
    pub points: Vec<[f64; 3]>,
    pub closed: bool,
}

/// Exact 3D NURBS curve (`[x, y, z, weight]` control points and full B-spline knots).
#[derive(Clone, Debug, PartialEq)]
pub struct NurbsCurveData {
    pub degree: usize,
    pub rational: bool,
    /// Control points as `[x, y, z, w]` (Euclidean position + weight).
    pub control_points: Vec<[f64; 4]>,
    /// Full B-spline knot vector of length `control_points.len() + degree + 1`.
    pub knots: Vec<f64>,
    pub domain: [f64; 2],
}

/// Exact 2D parameter-space NURBS curve (`[u, v, weight]` control points).
#[derive(Clone, Debug, PartialEq)]
pub struct NurbsCurve2dData {
    pub degree: usize,
    pub rational: bool,
    /// Control points as `[u, v, w]` (parameter coordinates + weight).
    pub control_points: Vec<[f64; 3]>,
    /// Full B-spline knot vector of length `control_points.len() + degree + 1`.
    pub knots: Vec<f64>,
    pub domain: [f64; 2],
}

/// 2D parameter-space trim curve for a NURBS surface.
#[derive(Clone, Debug, PartialEq)]
pub enum TrimCurveData {
    Nurbs2d(NurbsCurve2dData),
    Polyline2d(Vec<[f64; 2]>),
}

/// One closed parameter-space trim loop on a NURBS surface.
#[derive(Clone, Debug, PartialEq)]
pub struct TrimLoopData {
    pub curves: Vec<TrimCurveData>,
    /// `false` for outer boundary (`trim`), `true` for interior cutout (`hole`).
    pub is_hole: bool,
}

impl TrimLoopData {
    /// Constructs an outer trim loop (`trim`).
    pub fn outer(curves: Vec<TrimCurveData>) -> Self {
        Self {
            curves,
            is_hole: false,
        }
    }

    /// Constructs an interior hole loop (`hole`).
    pub fn hole(curves: Vec<TrimCurveData>) -> Self {
        Self {
            curves,
            is_hole: true,
        }
    }
}

/// Exact 3D NURBS surface (`v`-major / `u`-fastest control grid).
#[derive(Clone, Debug, PartialEq)]
pub struct NurbsSurfaceData {
    pub degree_u: usize,
    pub degree_v: usize,
    pub rational: bool,
    pub cv_count_u: usize,
    pub cv_count_v: usize,
    /// Control points as `[x, y, z, w]`, length `cv_count_u * cv_count_v`,
    /// indexed by `v * cv_count_u + u`.
    pub control_points: Vec<[f64; 4]>,
    /// Full B-spline knot vector in U of length `cv_count_u + degree_u + 1`.
    pub knots_u: Vec<f64>,
    /// Full B-spline knot vector in V of length `cv_count_v + degree_v + 1`.
    pub knots_v: Vec<f64>,
    pub domain_u: [f64; 2],
    pub domain_v: [f64; 2],
    pub trim_loops: Vec<TrimLoopData>,
}

/// Supported geometry payloads for OBJ export.
#[derive(Clone, Debug, PartialEq)]
pub enum ExportGeometry {
    Mesh(MeshData),
    Polyline(PolylineData),
    NurbsCurve(NurbsCurveData),
    NurbsSurface(NurbsSurfaceData),
}

/// One object submitted to the OBJ exporter.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportObject {
    pub name: Option<String>,
    pub layer: Option<String>,
    pub color: Option<ObjColor>,
    pub geometry: ExportGeometry,
}

/// Summary statistics for an exported OBJ/MTL job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ObjExportStats {
    pub object_count: usize,
    pub vertex_count: usize,
    pub face_count: usize,
    pub nurbs_surface_count: usize,
    pub nurbs_curve_count: usize,
    pub material_count: usize,
}

/// Encoded OBJ and optional MTL payloads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjExportOutput {
    pub obj_bytes: Vec<u8>,
    pub mtl_bytes: Option<Vec<u8>>,
    pub mtl_filename: Option<String>,
    pub stats: ObjExportStats,
}

/// Typed failure returned by [`export_obj`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObjExportError {
    EmptyInput,
    InvalidOptions(String),
    InvalidGeometry(String),
    LimitExceeded(String),
}

/// Converts openNURBS knots (`cv_count + degree - 1` elements) to a full clamped
/// B-spline knot vector (`cv_count + degree + 1` elements) by duplicating the
/// first and last knot once.
pub fn expand_opennurbs_knots(
    degree: usize,
    cv_count: usize,
    opennurbs_knots: &[f64],
) -> Result<Vec<f64>, ObjExportError> {
    if degree == 0 || degree > MAX_NURBS_DEGREE || cv_count <= degree || cv_count > MAX_NURBS_CVS {
        return Err(ObjExportError::InvalidGeometry(
            "invalid NURBS degree or control point count".to_string(),
        ));
    }
    let expected = cv_count
        .checked_add(degree)
        .and_then(|s| s.checked_sub(1))
        .ok_or_else(|| ObjExportError::LimitExceeded("knot length overflows".to_string()))?;
    if opennurbs_knots.len() != expected {
        return Err(ObjExportError::InvalidGeometry(
            "opennurbs knot length must equal cv_count + degree - 1".to_string(),
        ));
    }
    let first = *opennurbs_knots
        .first()
        .ok_or_else(|| ObjExportError::InvalidGeometry("empty knot vector".to_string()))?;
    let last = *opennurbs_knots
        .last()
        .ok_or_else(|| ObjExportError::InvalidGeometry("empty knot vector".to_string()))?;
    let total_len = expected
        .checked_add(2)
        .ok_or_else(|| ObjExportError::LimitExceeded("knot length overflows".to_string()))?;
    let mut full = Vec::with_capacity(total_len);
    full.push(first);
    full.extend_from_slice(opennurbs_knots);
    full.push(last);
    Ok(full)
}

#[inline]
fn canonical_zero(v: f64) -> f64 {
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

#[inline]
fn transform_point(p: [f64; 3], map_z_to_y: bool) -> [f64; 3] {
    if map_z_to_y {
        [
            canonical_zero(p[0]),
            canonical_zero(p[2]),
            canonical_zero(-p[1]),
        ]
    } else {
        [
            canonical_zero(p[0]),
            canonical_zero(p[1]),
            canonical_zero(p[2]),
        ]
    }
}

/// Formats a finite `f64` parameter/knot value with full round-trip precision
/// so parameter intervals and knot multiplicities are never collapsed.
fn format_param(value: f64) -> Result<String, ObjExportError> {
    if !value.is_finite() {
        return Err(ObjExportError::InvalidGeometry(
            "parameter or knot value is not finite".to_string(),
        ));
    }
    Ok(format!("{}", canonical_zero(value)))
}

/// Formats a finite `f64` with at most `sig_digits` (`1..=16`) significant digits.
pub fn format_sig_figs(value: f64, sig_digits: u8) -> Result<String, ObjExportError> {
    if !(1..=16).contains(&sig_digits) {
        return Err(ObjExportError::InvalidOptions(
            "significant_digits must be in 1..=16".to_string(),
        ));
    }
    if !value.is_finite() {
        return Err(ObjExportError::InvalidGeometry(
            "coordinate or knot value is not finite".to_string(),
        ));
    }
    if value == 0.0 {
        return Ok("0".to_string());
    }
    let negative = value.is_sign_negative();
    let v = value.abs();
    let prec = usize::from(sig_digits - 1);
    let sci = format!("{v:.prec$e}");
    let (mantissa, exp_str) = sci
        .split_once('e')
        .ok_or_else(|| ObjExportError::InvalidGeometry("float formatting failed".to_string()))?;
    let e: i32 = exp_str
        .parse()
        .map_err(|_| ObjExportError::InvalidGeometry("exponent parse failed".to_string()))?;
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() != usize::from(sig_digits) {
        return Err(ObjExportError::InvalidGeometry(
            "unexpected mantissa digit count".to_string(),
        ));
    }
    let mut out = String::with_capacity(28);
    if negative {
        out.push('-');
    }
    let sig_i32 = i32::from(sig_digits);
    if !(-4..sig_i32).contains(&e) {
        let mut frac = digits.get(1..).unwrap_or("").to_string();
        while frac.ends_with('0') {
            frac.pop();
        }
        if let Some(first) = digits.chars().next() {
            out.push(first);
        }
        if !frac.is_empty() {
            out.push('.');
            out.push_str(&frac);
        }
        out.push('e');
        let _ = write!(out, "{e:+03}");
    } else if e >= 0 {
        let int_len = (e + 1) as usize;
        let int_part = digits.get(..int_len).unwrap_or(&digits);
        let mut frac = digits.get(int_len..).unwrap_or("").to_string();
        while frac.ends_with('0') {
            frac.pop();
        }
        out.push_str(int_part);
        if !frac.is_empty() {
            out.push('.');
            out.push_str(&frac);
        }
    } else {
        let lead_zeros = (-e - 1) as usize;
        let mut frac = String::with_capacity(lead_zeros + digits.len());
        for _ in 0..lead_zeros {
            frac.push('0');
        }
        frac.push_str(&digits);
        while frac.ends_with('0') {
            frac.pop();
        }
        out.push('0');
        if !frac.is_empty() {
            out.push('.');
            out.push_str(&frac);
        }
    }
    Ok(out)
}

fn sanitize_name(raw: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\0') {
            continue;
        }
        if ch.is_whitespace() {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn validate_knots_and_domain(
    degree: usize,
    cv_count: usize,
    knots: &[f64],
    domain: [f64; 2],
    axis_label: &str,
) -> Result<(), ObjExportError> {
    if degree == 0 || degree > MAX_NURBS_DEGREE {
        return Err(ObjExportError::InvalidGeometry(format!(
            "{axis_label} NURBS degree must be in 1..={MAX_NURBS_DEGREE}"
        )));
    }
    if cv_count <= degree || cv_count > MAX_NURBS_CVS {
        return Err(ObjExportError::InvalidGeometry(format!(
            "{axis_label} control point count must be > degree and <= {MAX_NURBS_CVS}"
        )));
    }
    if knots.len() != cv_count + degree + 1 {
        return Err(ObjExportError::InvalidGeometry(format!(
            "{axis_label} knot vector length must equal cv_count + degree + 1"
        )));
    }
    if !knots.iter().all(|k| k.is_finite()) {
        return Err(ObjExportError::InvalidGeometry(format!(
            "{axis_label} knot vector contains non-finite value"
        )));
    }
    for pair in knots.windows(2) {
        if let [a, b] = pair {
            if b < a {
                return Err(ObjExportError::InvalidGeometry(format!(
                    "{axis_label} knot vector must be non-decreasing"
                )));
            }
        }
    }
    let (Some(&k_lo), Some(&k_hi)) = (knots.get(degree), knots.get(cv_count)) else {
        return Err(ObjExportError::InvalidGeometry(format!(
            "{axis_label} knot span missing"
        )));
    };
    if !domain[0].is_finite() || !domain[1].is_finite() || domain[0] >= domain[1] {
        return Err(ObjExportError::InvalidGeometry(format!(
            "{axis_label} domain must satisfy domain[0] < domain[1]"
        )));
    }
    if domain[0] < k_lo - 1e-12 || domain[1] > k_hi + 1e-12 {
        return Err(ObjExportError::InvalidGeometry(format!(
            "{axis_label} domain lies outside knot support"
        )));
    }
    Ok(())
}

fn validate_object(obj: &ExportObject) -> Result<(), ObjExportError> {
    if let Some(color) = obj.color {
        color.validate()?;
    }
    match &obj.geometry {
        ExportGeometry::Mesh(mesh) => {
            if mesh.vertices.len() > MAX_MESH_VERTICES {
                return Err(ObjExportError::LimitExceeded(
                    "mesh vertex count exceeds limit".to_string(),
                ));
            }
            if mesh.faces.len() > MAX_MESH_FACES {
                return Err(ObjExportError::LimitExceeded(
                    "mesh face count exceeds limit".to_string(),
                ));
            }
            for v in &mesh.vertices {
                if !v.iter().all(|c| c.is_finite()) {
                    return Err(ObjExportError::InvalidGeometry(
                        "mesh vertex coordinate is not finite".to_string(),
                    ));
                }
            }
            let n_verts = mesh.vertices.len();
            for face in &mesh.faces {
                if face.len() < 3 {
                    return Err(ObjExportError::InvalidGeometry(
                        "mesh face must have at least 3 vertices".to_string(),
                    ));
                }
                for &idx in face {
                    if idx >= n_verts {
                        return Err(ObjExportError::InvalidGeometry(
                            "mesh face vertex index out of bounds".to_string(),
                        ));
                    }
                }
            }
        }
        ExportGeometry::Polyline(poly) => {
            if poly.points.len() < 2 {
                return Err(ObjExportError::InvalidGeometry(
                    "polyline must have at least 2 points".to_string(),
                ));
            }
            if poly.points.len() > MAX_MESH_VERTICES {
                return Err(ObjExportError::LimitExceeded(
                    "polyline point count exceeds limit".to_string(),
                ));
            }
            for p in &poly.points {
                if !p.iter().all(|c| c.is_finite()) {
                    return Err(ObjExportError::InvalidGeometry(
                        "polyline point is not finite".to_string(),
                    ));
                }
            }
        }
        ExportGeometry::NurbsCurve(curve) => {
            validate_knots_and_domain(
                curve.degree,
                curve.control_points.len(),
                &curve.knots,
                curve.domain,
                "curve",
            )?;
            for cp in &curve.control_points {
                if !cp.iter().all(|c| c.is_finite()) || cp[3] <= 0.0 {
                    return Err(ObjExportError::InvalidGeometry(
                        "NURBS curve control point must be finite with positive weight".to_string(),
                    ));
                }
            }
        }
        ExportGeometry::NurbsSurface(surf) => {
            let expected_cvs = surf
                .cv_count_u
                .checked_mul(surf.cv_count_v)
                .ok_or_else(|| {
                    ObjExportError::LimitExceeded("surface control grid size overflows".to_string())
                })?;
            if expected_cvs != surf.control_points.len() {
                return Err(ObjExportError::InvalidGeometry(
                    "surface control_points length must equal cv_count_u * cv_count_v".to_string(),
                ));
            }
            if expected_cvs > MAX_NURBS_CVS {
                return Err(ObjExportError::LimitExceeded(
                    "surface control point count exceeds limit".to_string(),
                ));
            }
            validate_knots_and_domain(
                surf.degree_u,
                surf.cv_count_u,
                &surf.knots_u,
                surf.domain_u,
                "surface U",
            )?;
            validate_knots_and_domain(
                surf.degree_v,
                surf.cv_count_v,
                &surf.knots_v,
                surf.domain_v,
                "surface V",
            )?;
            for cp in &surf.control_points {
                if !cp.iter().all(|c| c.is_finite()) || cp[3] <= 0.0 {
                    return Err(ObjExportError::InvalidGeometry(
                        "NURBS surface control point must be finite with positive weight"
                            .to_string(),
                    ));
                }
            }
            for trim_loop in &surf.trim_loops {
                if trim_loop.curves.is_empty() {
                    return Err(ObjExportError::InvalidGeometry(
                        "trim loop must contain at least one trim curve".to_string(),
                    ));
                }
                for trim_curve in &trim_loop.curves {
                    match trim_curve {
                        TrimCurveData::Nurbs2d(c2) => {
                            validate_knots_and_domain(
                                c2.degree,
                                c2.control_points.len(),
                                &c2.knots,
                                c2.domain,
                                "trim 2D curve",
                            )?;
                            for cp in &c2.control_points {
                                if !cp.iter().all(|c| c.is_finite()) || cp[2] <= 0.0 {
                                    return Err(ObjExportError::InvalidGeometry(
                                        "2D trim control point must be finite with positive weight"
                                            .to_string(),
                                    ));
                                }
                            }
                        }
                        TrimCurveData::Polyline2d(pts) => {
                            if pts.len() < 2 {
                                return Err(ObjExportError::InvalidGeometry(
                                    "2D trim polyline must have at least 2 points".to_string(),
                                ));
                            }
                            for p in pts {
                                if !p[0].is_finite() || !p[1].is_finite() {
                                    return Err(ObjExportError::InvalidGeometry(
                                        "2D trim polyline point is not finite".to_string(),
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct WeldHasher(u64);

impl Hasher for WeldHasher {
    #[inline]
    fn finish(&self) -> u64 {
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0 ^ i).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 ^= self.0 >> 32;
    }
}

fn quantize_coord(v: f64, quant: f64) -> Option<u64> {
    if !v.is_finite() {
        return None;
    }
    let scaled = v * quant;
    if !scaled.is_finite() {
        return None;
    }
    let rounded = scaled.round_ties_even();
    Some(if rounded == 0.0 { 0 } else { rounded.to_bits() })
}

/// Welds coincident vertices on a polygon mesh (triangles, quads, or n-gons)
/// and removes degenerate faces whose deduplicated corner ring has fewer than 3
/// distinct consecutive vertices.
fn weld_polygon_mesh(mesh: &MeshData, tol: f64) -> Result<MeshData, ObjExportError> {
    let quant = 1.0_f64 / tol;
    if !quant.is_finite() {
        return Err(ObjExportError::InvalidOptions(
            "weld tolerance inverse is not finite".to_string(),
        ));
    }
    let mut table: HashMap<[u64; 3], usize, BuildHasherDefault<WeldHasher>> =
        HashMap::with_capacity_and_hasher(mesh.vertices.len(), BuildHasherDefault::default());
    let mut out_verts = Vec::with_capacity(mesh.vertices.len());
    let mut remap = Vec::with_capacity(mesh.vertices.len());

    for &v in &mesh.vertices {
        let key = [
            quantize_coord(v[0], quant)
                .ok_or_else(|| ObjExportError::InvalidGeometry("non-finite vertex".into()))?,
            quantize_coord(v[1], quant)
                .ok_or_else(|| ObjExportError::InvalidGeometry("non-finite vertex".into()))?,
            quantize_coord(v[2], quant)
                .ok_or_else(|| ObjExportError::InvalidGeometry("non-finite vertex".into()))?,
        ];
        let idx = match table.entry(key) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let next = out_verts.len();
                entry.insert(next);
                out_verts.push(v);
                next
            }
        };
        remap.push(idx);
    }

    let mut out_faces = Vec::with_capacity(mesh.faces.len());
    let mut seen: std::collections::HashSet<usize, BuildHasherDefault<WeldHasher>> =
        std::collections::HashSet::with_hasher(BuildHasherDefault::default());
    for face in &mesh.faces {
        let mut ring = Vec::with_capacity(face.len());
        for &raw_idx in face {
            let mapped = *remap.get(raw_idx).ok_or_else(|| {
                ObjExportError::InvalidGeometry("face index out of bounds".to_string())
            })?;
            if ring.last().copied() != Some(mapped) {
                ring.push(mapped);
            }
        }
        if ring.len() > 1 && ring.first() == ring.last() {
            ring.pop();
        }
        if ring.len() < 3 {
            continue;
        }
        // Check for duplicate non-adjacent corners in O(k) using a reused hash set.
        seen.clear();
        let all_distinct = ring.iter().all(|&v| seen.insert(v));
        if all_distinct {
            out_faces.push(ring);
        }
    }

    Ok(MeshData {
        vertices: out_verts,
        faces: out_faces,
    })
}

fn find_span(degree: usize, cv_count: usize, knots: &[f64], u: f64) -> Option<usize> {
    let u_min = *knots.get(degree)?;
    let u_max = *knots.get(cv_count)?;
    let active = knots.get(degree..cv_count)?;
    if u <= u_min {
        let offset = active.partition_point(|&v| v <= u_min);
        let k = degree + offset.saturating_sub(1);
        return Some(k.min(cv_count - 1));
    }
    if u >= u_max {
        return Some(cv_count - 1);
    }
    let offset = active.partition_point(|&v| v <= u);
    Some(degree + offset.saturating_sub(1))
}

fn de_boor_active_4d(
    degree: usize,
    knots: &[f64],
    k: usize,
    active_homogeneous: &mut [[f64; 4]],
    u: f64,
) -> Option<[f64; 4]> {
    if active_homogeneous.len() != degree + 1 {
        return None;
    }
    for r in 1..=degree {
        for j in (r..=degree).rev() {
            let lo = *knots.get(j + k - degree)?;
            let hi = *knots.get(j + 1 + k - r)?;
            let denom = hi - lo;
            let alpha = if denom == 0.0 { 0.0 } else { (u - lo) / denom };
            let prev = *active_homogeneous.get(j - 1)?;
            let curr = *active_homogeneous.get(j)?;
            let slot = active_homogeneous.get_mut(j)?;
            for axis in 0..4 {
                slot[axis] = (1.0 - alpha) * prev[axis] + alpha * curr[axis];
            }
        }
    }
    active_homogeneous.get(degree).copied()
}

fn eval_nurbs_curve_3d(curve: &NurbsCurveData, u: f64) -> Result<[f64; 3], ObjExportError> {
    let cv_count = curve.control_points.len();
    let u_clamped = u.clamp(curve.domain[0], curve.domain[1]);
    let k = find_span(curve.degree, cv_count, &curve.knots, u_clamped)
        .ok_or_else(|| ObjExportError::InvalidGeometry("curve span lookup failed".to_string()))?;
    let start = k
        .checked_sub(curve.degree)
        .ok_or_else(|| ObjExportError::InvalidGeometry("curve span underflow".to_string()))?;
    let window = curve
        .control_points
        .get(start..=k)
        .ok_or_else(|| ObjExportError::InvalidGeometry("curve window out of bounds".to_string()))?;
    let w_scale = if curve.rational {
        window.iter().fold(0.0_f64, |m, cp| m.max(cp[3].abs()))
    } else {
        1.0
    };
    if !w_scale.is_finite() || w_scale <= 0.0 {
        return Err(ObjExportError::InvalidGeometry(
            "curve weight scale must be positive and finite".to_string(),
        ));
    }
    let mut active: Vec<[f64; 4]> = window
        .iter()
        .map(|cp| {
            let w = if curve.rational { cp[3] / w_scale } else { 1.0 };
            [cp[0] * w, cp[1] * w, cp[2] * w, w]
        })
        .collect();
    let h = de_boor_active_4d(curve.degree, &curve.knots, k, &mut active, u_clamped)
        .ok_or_else(|| ObjExportError::InvalidGeometry("curve evaluation failed".to_string()))?;
    if !h[3].is_finite() || h[3] <= 0.0 {
        return Err(ObjExportError::InvalidGeometry(
            "curve homogeneous weight vanished during evaluation".to_string(),
        ));
    }
    Ok([h[0] / h[3], h[1] / h[3], h[2] / h[3]])
}

fn eval_nurbs_curve_2d(curve: &NurbsCurve2dData, u: f64) -> Result<[f64; 2], ObjExportError> {
    let cv_count = curve.control_points.len();
    let u_clamped = u.clamp(curve.domain[0], curve.domain[1]);
    let k = find_span(curve.degree, cv_count, &curve.knots, u_clamped)
        .ok_or_else(|| ObjExportError::InvalidGeometry("2D trim span lookup failed".to_string()))?;
    let start = k
        .checked_sub(curve.degree)
        .ok_or_else(|| ObjExportError::InvalidGeometry("2D trim span underflow".to_string()))?;
    let window = curve.control_points.get(start..=k).ok_or_else(|| {
        ObjExportError::InvalidGeometry("2D trim window out of bounds".to_string())
    })?;
    let w_scale = if curve.rational {
        window.iter().fold(0.0_f64, |m, cp| m.max(cp[2].abs()))
    } else {
        1.0
    };
    if !w_scale.is_finite() || w_scale <= 0.0 {
        return Err(ObjExportError::InvalidGeometry(
            "2D trim weight scale must be positive and finite".to_string(),
        ));
    }
    let mut active: Vec<[f64; 4]> = window
        .iter()
        .map(|cp| {
            let w = if curve.rational { cp[2] / w_scale } else { 1.0 };
            [cp[0] * w, cp[1] * w, 0.0, w]
        })
        .collect();
    let h = de_boor_active_4d(curve.degree, &curve.knots, k, &mut active, u_clamped)
        .ok_or_else(|| ObjExportError::InvalidGeometry("2D trim evaluation failed".to_string()))?;
    if !h[3].is_finite() || h[3] <= 0.0 {
        return Err(ObjExportError::InvalidGeometry(
            "2D trim homogeneous weight vanished".to_string(),
        ));
    }
    Ok([h[0] / h[3], h[1] / h[3]])
}

fn eval_nurbs_surface(surf: &NurbsSurfaceData, u: f64, v: f64) -> Result<[f64; 3], ObjExportError> {
    let u_clamped = u.clamp(surf.domain_u[0], surf.domain_u[1]);
    let v_clamped = v.clamp(surf.domain_v[0], surf.domain_v[1]);
    let k_u = find_span(surf.degree_u, surf.cv_count_u, &surf.knots_u, u_clamped)
        .ok_or_else(|| ObjExportError::InvalidGeometry("surface U span failed".to_string()))?;
    let u_start = k_u
        .checked_sub(surf.degree_u)
        .ok_or_else(|| ObjExportError::InvalidGeometry("surface U start failed".to_string()))?;
    let k_v = find_span(surf.degree_v, surf.cv_count_v, &surf.knots_v, v_clamped)
        .ok_or_else(|| ObjExportError::InvalidGeometry("surface V span failed".to_string()))?;
    let v_start = k_v
        .checked_sub(surf.degree_v)
        .ok_or_else(|| ObjExportError::InvalidGeometry("surface V start failed".to_string()))?;

    let w_scale = if surf.rational {
        let mut m = 0.0_f64;
        for row in v_start..=k_v {
            let base = row * surf.cv_count_u;
            let slice = surf
                .control_points
                .get(base + u_start..=base + k_u)
                .ok_or_else(|| {
                    ObjExportError::InvalidGeometry("surface row out of bounds".into())
                })?;
            for cp in slice {
                m = m.max(cp[3].abs());
            }
        }
        m
    } else {
        1.0
    };
    if !w_scale.is_finite() || w_scale <= 0.0 {
        return Err(ObjExportError::InvalidGeometry(
            "surface weight scale must be positive and finite".to_string(),
        ));
    }

    let mut v_curve_hom = Vec::with_capacity(surf.degree_v + 1);
    let mut row_active = Vec::with_capacity(surf.degree_u + 1);
    for row in v_start..=k_v {
        row_active.clear();
        let base = row * surf.cv_count_u;
        let slice = surf
            .control_points
            .get(base + u_start..=base + k_u)
            .ok_or_else(|| ObjExportError::InvalidGeometry("surface row out of bounds".into()))?;
        for cp in slice {
            let w = if surf.rational { cp[3] / w_scale } else { 1.0 };
            row_active.push([cp[0] * w, cp[1] * w, cp[2] * w, w]);
        }
        let pt = de_boor_active_4d(
            surf.degree_u,
            &surf.knots_u,
            k_u,
            &mut row_active,
            u_clamped,
        )
        .ok_or_else(|| ObjExportError::InvalidGeometry("surface U evaluation failed".into()))?;
        v_curve_hom.push(pt);
    }

    let h = de_boor_active_4d(
        surf.degree_v,
        &surf.knots_v,
        k_v,
        &mut v_curve_hom,
        v_clamped,
    )
    .ok_or_else(|| ObjExportError::InvalidGeometry("surface V evaluation failed".into()))?;
    if !h[3].is_finite() || h[3] <= 0.0 {
        return Err(ObjExportError::InvalidGeometry(
            "surface homogeneous weight vanished during evaluation".to_string(),
        ));
    }
    Ok([h[0] / h[3], h[1] / h[3], h[2] / h[3]])
}

#[inline]
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn dist_sq3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = sub3(a, b);
    dot3(d, d)
}

fn point_to_triangle_dist_sq(p: [f64; 3], a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> f64 {
    let ab = sub3(b, a);
    let ac = sub3(c, a);
    let ap = sub3(p, a);
    let d1 = dot3(ab, ap);
    let d2 = dot3(ac, ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return dist_sq3(p, a);
    }
    let bp = sub3(p, b);
    let d3 = dot3(ab, bp);
    let d4 = dot3(ac, bp);
    if d3 >= 0.0 && d4 <= d3 {
        return dist_sq3(p, b);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let denom = d1 - d3;
        let v = if denom == 0.0 { 0.0 } else { d1 / denom };
        let q = [a[0] + v * ab[0], a[1] + v * ab[1], a[2] + v * ab[2]];
        return dist_sq3(p, q);
    }
    let cp = sub3(p, c);
    let d5 = dot3(ab, cp);
    let d6 = dot3(ac, cp);
    if d6 >= 0.0 && d5 <= d6 {
        return dist_sq3(p, c);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let denom = d2 - d6;
        let w = if denom == 0.0 { 0.0 } else { d2 / denom };
        let q = [a[0] + w * ac[0], a[1] + w * ac[1], a[2] + w * ac[2]];
        return dist_sq3(p, q);
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let denom = (d4 - d3) + (d5 - d6);
        let w = if denom == 0.0 { 0.0 } else { (d4 - d3) / denom };
        let bc = sub3(c, b);
        let q = [b[0] + w * bc[0], b[1] + w * bc[1], b[2] + w * bc[2]];
        return dist_sq3(p, q);
    }
    let denom = va + vb + vc;
    if denom == 0.0 {
        return dist_sq3(p, a);
    }
    let v = vb / denom;
    let w = vc / denom;
    let q = [
        a[0] + ab[0] * v + ac[0] * w,
        a[1] + ab[1] * v + ac[1] * w,
        a[2] + ab[2] * v + ac[2] * w,
    ];
    dist_sq3(p, q)
}

#[inline]
fn point_to_segment_dist_sq(p: [f64; 3], a: [f64; 3], b: [f64; 3]) -> f64 {
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ap = [p[0] - a[0], p[1] - a[1], p[2] - a[2]];
    let ab_len_sq = ab[0] * ab[0] + ab[1] * ab[1] + ab[2] * ab[2];
    if ab_len_sq <= 1e-30 {
        return ap[0] * ap[0] + ap[1] * ap[1] + ap[2] * ap[2];
    }
    let t = ((ap[0] * ab[0] + ap[1] * ab[1] + ap[2] * ab[2]) / ab_len_sq).clamp(0.0, 1.0);
    let dx = p[0] - (a[0] + t * ab[0]);
    let dy = p[1] - (a[1] + t * ab[1]);
    let dz = p[2] - (a[2] + t * ab[2]);
    dx * dx + dy * dy + dz * dz
}

#[inline]
fn chord_turn_exceeds_cos(a: [f64; 3], m: [f64; 3], b: [f64; 3], min_cos: f64) -> bool {
    let v1 = [m[0] - a[0], m[1] - a[1], m[2] - a[2]];
    let v2 = [b[0] - m[0], b[1] - m[1], b[2] - m[2]];
    let l1_sq = v1[0] * v1[0] + v1[1] * v1[1] + v1[2] * v1[2];
    let l2_sq = v2[0] * v2[0] + v2[1] * v2[1] + v2[2] * v2[2];
    if l1_sq <= 1e-24 || l2_sq <= 1e-24 {
        return false;
    }
    let denom = (l1_sq * l2_sq).sqrt();
    if denom <= 1e-24 {
        return false;
    }
    let cos_theta = ((v1[0] * v2[0] + v1[1] * v2[1] + v1[2] * v2[2]) / denom).clamp(-1.0, 1.0);
    cos_theta < min_cos
}

fn seed_params_from_knots(knots: &[f64], domain: [f64; 2]) -> Vec<f64> {
    let mut params = vec![domain[0]];
    for &k in knots {
        if k > domain[0] && k < domain[1] && params.last().is_none_or(|&prev| k > prev) {
            params.push(k);
        }
    }
    if domain[1] > domain[0] {
        params.push(domain[1]);
    }
    params
}

fn sample_nurbs_curve_3d_adaptive(
    curve: &NurbsCurveData,
    tol: f64,
    angle_deg: f64,
) -> Result<Vec<[f64; 3]>, ObjExportError> {
    let tol_sq = tol * tol;
    let min_cos = angle_deg.to_radians().dcos();
    let seeds = seed_params_from_knots(&curve.knots, curve.domain);
    if seeds.len() > MAX_MESH_VERTICES {
        return Err(ObjExportError::LimitExceeded(
            "curve knot seed count exceeds MAX_MESH_VERTICES".to_string(),
        ));
    }
    let mut params = vec![*seeds.first().unwrap_or(&curve.domain[0])];
    for pair in seeds.windows(2) {
        if let [t0, t1] = *pair {
            refine_curve_interval_3d(curve, t0, t1, tol_sq, min_cos, 0, &mut params)?;
        }
    }
    let mut points = Vec::with_capacity(params.len());
    for t in params {
        points.push(eval_nurbs_curve_3d(curve, t)?);
    }
    Ok(points)
}

fn refine_curve_interval_3d(
    curve: &NurbsCurveData,
    t0: f64,
    t1: f64,
    tol_sq: f64,
    min_cos: f64,
    depth: u32,
    out_params: &mut Vec<f64>,
) -> Result<(), ObjExportError> {
    if out_params.len() >= MAX_MESH_VERTICES {
        return Err(ObjExportError::LimitExceeded(
            "curve sample count exceeds MAX_MESH_VERTICES".to_string(),
        ));
    }
    let p0 = eval_nurbs_curve_3d(curve, t0)?;
    let p1 = eval_nurbs_curve_3d(curve, t1)?;
    let tm = 0.5 * (t0 + t1);
    let pm = eval_nurbs_curve_3d(curve, tm)?;
    let probes = (2 * curve.degree + 3).max(5);
    let mut max_dist_sq = point_to_segment_dist_sq(pm, p0, p1);
    for i in 1..=probes {
        let u = t0 + (t1 - t0) * (i as f64) / ((probes + 1) as f64);
        let p = eval_nurbs_curve_3d(curve, u)?;
        max_dist_sq = max_dist_sq.max(point_to_segment_dist_sq(p, p0, p1));
    }
    let needs_split = max_dist_sq > tol_sq || chord_turn_exceeds_cos(p0, pm, p1, min_cos);
    if !needs_split {
        out_params.push(t1);
        return Ok(());
    }
    if depth >= 14 {
        return Err(ObjExportError::LimitExceeded(
            "curve chordal tolerance could not be met within subdivision depth".to_string(),
        ));
    }
    refine_curve_interval_3d(curve, t0, tm, tol_sq, min_cos, depth + 1, out_params)?;
    refine_curve_interval_3d(curve, tm, t1, tol_sq, min_cos, depth + 1, out_params)?;
    Ok(())
}

fn sample_nurbs_curve_2d_adaptive(
    curve: &NurbsCurve2dData,
    tol: f64,
) -> Result<Vec<[f64; 2]>, ObjExportError> {
    const MAX_TRIM_SAMPLES: usize = 16_384;
    let tol_sq = tol * tol;
    let seeds = seed_params_from_knots(&curve.knots, curve.domain);
    if seeds.len() > MAX_TRIM_SAMPLES {
        return Err(ObjExportError::LimitExceeded(
            "2D trim seed count exceeds limit".to_string(),
        ));
    }
    let mut params = vec![*seeds.first().unwrap_or(&curve.domain[0])];
    for pair in seeds.windows(2) {
        if let [t0, t1] = *pair {
            refine_curve_interval_2d(curve, t0, t1, tol_sq, 0, MAX_TRIM_SAMPLES, &mut params)?;
        }
    }
    let mut pts = Vec::with_capacity(params.len());
    for t in params {
        pts.push(eval_nurbs_curve_2d(curve, t)?);
    }
    Ok(pts)
}

fn refine_curve_interval_2d(
    curve: &NurbsCurve2dData,
    t0: f64,
    t1: f64,
    tol_sq: f64,
    depth: u32,
    max_samples: usize,
    out_params: &mut Vec<f64>,
) -> Result<(), ObjExportError> {
    if out_params.len() >= max_samples {
        return Err(ObjExportError::LimitExceeded(
            "2D trim sample count exceeds limit".to_string(),
        ));
    }
    let a = eval_nurbs_curve_2d(curve, t0)?;
    let b = eval_nurbs_curve_2d(curve, t1)?;
    let a3 = [a[0], a[1], 0.0];
    let b3 = [b[0], b[1], 0.0];
    let probes = (2 * curve.degree + 3).max(5);
    let mut max_d_sq = 0.0_f64;
    for i in 1..=probes {
        let u = t0 + (t1 - t0) * (i as f64) / ((probes + 1) as f64);
        let pt = eval_nurbs_curve_2d(curve, u)?;
        max_d_sq = max_d_sq.max(point_to_segment_dist_sq([pt[0], pt[1], 0.0], a3, b3));
    }
    if max_d_sq <= tol_sq {
        out_params.push(t1);
        return Ok(());
    }
    if depth >= 14 {
        return Err(ObjExportError::LimitExceeded(
            "2D trim chordal tolerance could not be met within subdivision depth".to_string(),
        ));
    }
    let tm = 0.5 * (t0 + t1);
    refine_curve_interval_2d(curve, t0, tm, tol_sq, depth + 1, max_samples, out_params)?;
    refine_curve_interval_2d(curve, tm, t1, tol_sq, depth + 1, max_samples, out_params)?;
    Ok(())
}

fn refine_surface_axis(
    surf: &NurbsSurfaceData,
    is_u: bool,
    primary: &mut Vec<f64>,
    cross_samples: &[f64],
    tol_sq: f64,
    min_cos: f64,
) -> Result<(), ObjExportError> {
    let max_samples = MAX_TESS_STEPS_PER_AXIS + 1;
    let deg = if is_u { surf.degree_u } else { surf.degree_v };
    let probes = (2 * deg + 3).max(5);
    let mut pass = 0usize;
    while pass < 10 && primary.len() < max_samples {
        let mut next = Vec::with_capacity((primary.len() * 2).min(max_samples));
        if let Some(&first) = primary.first() {
            next.push(first);
        }
        let mut split_any = false;
        let intervals = primary.len().saturating_sub(1);
        for (idx, pair) in primary.windows(2).enumerate() {
            let [t0, t1] = *pair else { continue };
            let remaining_endpoints = intervals.saturating_sub(idx);
            let can_split = next.len() + 1 + remaining_endpoints <= max_samples;
            if can_split {
                let tm = 0.5 * (t0 + t1);
                let mut needs_split = false;
                for &other in cross_samples {
                    let (p0, pm, p1) = if is_u {
                        (
                            eval_nurbs_surface(surf, t0, other)?,
                            eval_nurbs_surface(surf, tm, other)?,
                            eval_nurbs_surface(surf, t1, other)?,
                        )
                    } else {
                        (
                            eval_nurbs_surface(surf, other, t0)?,
                            eval_nurbs_surface(surf, other, tm)?,
                            eval_nurbs_surface(surf, other, t1)?,
                        )
                    };
                    if chord_turn_exceeds_cos(p0, pm, p1, min_cos) {
                        needs_split = true;
                        break;
                    }
                    for i in 1..=probes {
                        let u = t0 + (t1 - t0) * (i as f64) / ((probes + 1) as f64);
                        let p = if is_u {
                            eval_nurbs_surface(surf, u, other)?
                        } else {
                            eval_nurbs_surface(surf, other, u)?
                        };
                        if point_to_segment_dist_sq(p, p0, p1) > tol_sq {
                            needs_split = true;
                            break;
                        }
                    }
                    if needs_split {
                        break;
                    }
                }
                if needs_split {
                    next.push(tm);
                    split_any = true;
                }
            }
            next.push(t1);
        }
        *primary = next;
        if !split_any {
            break;
        }
        pass += 1;
    }
    Ok(())
}

fn refine_surface_cells_diagonal(
    surf: &NurbsSurfaceData,
    u_params: &mut Vec<f64>,
    v_params: &mut Vec<f64>,
    tol_sq: f64,
) -> Result<(), ObjExportError> {
    let max_samples = MAX_TESS_STEPS_PER_AXIS + 1;
    for _pass in 0..8 {
        if u_params.len() >= max_samples && v_params.len() >= max_samples {
            break;
        }
        let nu = u_params.len();
        let nv = v_params.len();
        let mut split_u = vec![false; nu.saturating_sub(1)];
        let mut split_v = vec![false; nv.saturating_sub(1)];
        let mut any_split = false;
        for j in 0..nv.saturating_sub(1) {
            for i in 0..nu.saturating_sub(1) {
                let (Some(&u0), Some(&u1), Some(&v0), Some(&v1)) = (
                    u_params.get(i),
                    u_params.get(i + 1),
                    v_params.get(j),
                    v_params.get(j + 1),
                ) else {
                    continue;
                };
                let p00 = eval_nurbs_surface(surf, u0, v0)?;
                let p10 = eval_nurbs_surface(surf, u1, v0)?;
                let p11 = eval_nurbs_surface(surf, u1, v1)?;
                let p01 = eval_nurbs_surface(surf, u0, v1)?;
                let pc = eval_nurbs_surface(surf, 0.5 * (u0 + u1), 0.5 * (v0 + v1))?;
                // Measure deviation against the two emitted triangles (p00,p10,p11) and (p00,p11,p01).
                let tri_dist_sq = point_to_triangle_dist_sq(pc, p00, p10, p11)
                    .min(point_to_triangle_dist_sq(pc, p00, p11, p01));
                if tri_dist_sq > tol_sq {
                    if let Some(su) = split_u.get_mut(i) {
                        *su = true;
                    }
                    if let Some(sv) = split_v.get_mut(j) {
                        *sv = true;
                    }
                    any_split = true;
                }
            }
        }
        if !any_split {
            break;
        }
        let mut inserted = false;
        if u_params.len() < max_samples {
            let mut next_u = Vec::with_capacity((u_params.len() * 2).min(max_samples));
            if let Some(&first) = u_params.first() {
                next_u.push(first);
            }
            let intervals = u_params.len().saturating_sub(1);
            for (i, pair) in u_params.windows(2).enumerate() {
                let [u0, u1] = *pair else { continue };
                let rem = intervals.saturating_sub(i);
                if split_u.get(i).copied().unwrap_or(false) && next_u.len() + 1 + rem <= max_samples
                {
                    next_u.push(0.5 * (u0 + u1));
                    inserted = true;
                }
                next_u.push(u1);
            }
            *u_params = next_u;
        }
        if v_params.len() < max_samples {
            let mut next_v = Vec::with_capacity((v_params.len() * 2).min(max_samples));
            if let Some(&first) = v_params.first() {
                next_v.push(first);
            }
            let intervals = v_params.len().saturating_sub(1);
            for (j, pair) in v_params.windows(2).enumerate() {
                let [v0, v1] = *pair else { continue };
                let rem = intervals.saturating_sub(j);
                if split_v.get(j).copied().unwrap_or(false) && next_v.len() + 1 + rem <= max_samples
                {
                    next_v.push(0.5 * (v0 + v1));
                    inserted = true;
                }
                next_v.push(v1);
            }
            *v_params = next_v;
        }
        if !inserted {
            break;
        }
    }
    Ok(())
}

struct TrimPolygonRing {
    is_hole: bool,
    pts: Vec<[f64; 2]>,
}

fn build_trim_polygons(
    loops: &[TrimLoopData],
    tol: f64,
) -> Result<Vec<TrimPolygonRing>, ObjExportError> {
    let mut polys = Vec::with_capacity(loops.len());
    let uv_tol = (tol * 0.1).clamp(1e-5, 1e-2);
    for trim_loop in loops {
        let mut ring = Vec::new();
        for curve in &trim_loop.curves {
            let pts = match curve {
                TrimCurveData::Nurbs2d(c2) => sample_nurbs_curve_2d_adaptive(c2, uv_tol)?,
                TrimCurveData::Polyline2d(p) => p.clone(),
            };
            for pt in pts {
                if ring.last().is_none_or(|&prev: &[f64; 2]| {
                    (prev[0] - pt[0]).abs() > 1e-12 || (prev[1] - pt[1]).abs() > 1e-12
                }) {
                    ring.push(pt);
                }
            }
        }
        if ring.len() >= 3 {
            polys.push(TrimPolygonRing {
                is_hole: trim_loop.is_hole,
                pts: ring,
            });
        }
    }
    Ok(polys)
}

fn point_in_ring_parity(uv: [f64; 2], rings: &[&Vec<[f64; 2]>]) -> bool {
    let mut inside = false;
    for ring in rings {
        let n = ring.len();
        if n < 3 {
            continue;
        }
        let mut j = n - 1;
        for i in 0..n {
            if let (Some(&pi), Some(&pj)) = (ring.get(i), ring.get(j)) {
                let intersects = ((pi[1] > uv[1]) != (pj[1] > uv[1]))
                    && (uv[0]
                        < (pj[0] - pi[0]) * (uv[1] - pi[1]) / (pj[1] - pi[1] + 1e-30) + pi[0]);
                if intersects {
                    inside = !inside;
                }
            }
            j = i;
        }
    }
    inside
}

fn point_in_trim_loops(uv: [f64; 2], loops: &[TrimPolygonRing]) -> bool {
    if loops.is_empty() {
        return true;
    }
    let outers: Vec<&Vec<[f64; 2]>> = loops
        .iter()
        .filter(|l| !l.is_hole)
        .map(|l| &l.pts)
        .collect();
    let holes: Vec<&Vec<[f64; 2]>> = loops.iter().filter(|l| l.is_hole).map(|l| &l.pts).collect();
    // When only hole loops exist, Wavefront OBJ keeps the entire parameter domain minus holes.
    let in_outer = if outers.is_empty() {
        true
    } else {
        point_in_ring_parity(uv, &outers)
    };
    let in_hole = !holes.is_empty() && point_in_ring_parity(uv, &holes);
    in_outer && !in_hole
}

fn point_in_uv_triangle(p: [f64; 2], a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> bool {
    let cross = |o: [f64; 2], u: [f64; 2], v: [f64; 2]| -> f64 {
        (u[0] - o[0]) * (v[1] - o[1]) - (u[1] - o[1]) * (v[0] - o[0])
    };
    let d1 = cross(p, a, b);
    let d2 = cross(p, b, c);
    let d3 = cross(p, c, a);
    let has_neg = d1 < -1e-12 || d2 < -1e-12 || d3 < -1e-12;
    let has_pos = d1 > 1e-12 || d2 > 1e-12 || d3 > 1e-12;
    !(has_neg && has_pos)
}

fn segments_intersect_2d(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let orient = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| -> f64 {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    let o1 = orient(a, b, c);
    let o2 = orient(a, b, d);
    let o3 = orient(c, d, a);
    let o4 = orient(c, d, b);
    (o1 * o2 < 0.0) && (o3 * o4 < 0.0)
}

fn triangle_crosses_trim_boundary(tri: [[f64; 2]; 3], loops: &[TrimPolygonRing]) -> bool {
    let c0 = point_in_trim_loops(tri[0], loops);
    let c1 = point_in_trim_loops(tri[1], loops);
    let c2 = point_in_trim_loops(tri[2], loops);
    if c0 != c1 || c1 != c2 {
        return true;
    }
    let min_u = tri[0][0].min(tri[1][0]).min(tri[2][0]);
    let max_u = tri[0][0].max(tri[1][0]).max(tri[2][0]);
    let min_v = tri[0][1].min(tri[1][1]).min(tri[2][1]);
    let max_v = tri[0][1].max(tri[1][1]).max(tri[2][1]);

    for ring_wrap in loops {
        let ring = &ring_wrap.pts;
        let n = ring.len();
        if n < 2 {
            continue;
        }
        for i in 0..n {
            let Some(&p0) = ring.get(i) else { continue };
            if p0[0] >= min_u - 1e-12
                && p0[0] <= max_u + 1e-12
                && p0[1] >= min_v - 1e-12
                && p0[1] <= max_v + 1e-12
                && point_in_uv_triangle(p0, tri[0], tri[1], tri[2])
            {
                return true;
            }
            let Some(&p1) = ring.get((i + 1) % n) else {
                continue;
            };
            if (p0[0].max(p1[0]) < min_u)
                || (p0[0].min(p1[0]) > max_u)
                || (p0[1].max(p1[1]) < min_v)
                || (p0[1].min(p1[1]) > max_v)
            {
                continue;
            }
            if segments_intersect_2d(tri[0], tri[1], p0, p1)
                || segments_intersect_2d(tri[1], tri[2], p0, p1)
                || segments_intersect_2d(tri[2], tri[0], p0, p1)
            {
                return true;
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn emit_trimmed_uv_triangle(
    surf: &NurbsSurfaceData,
    tri_uv: [[f64; 2]; 3],
    tri_idx: [usize; 3],
    loops: &[TrimPolygonRing],
    depth: u32,
    vertices: &mut Vec<[f64; 3]>,
    faces: &mut Vec<Vec<usize>>,
) -> Result<(), ObjExportError> {
    if !triangle_crosses_trim_boundary(tri_uv, loops) {
        let centroid = [
            (tri_uv[0][0] + tri_uv[1][0] + tri_uv[2][0]) / 3.0,
            (tri_uv[0][1] + tri_uv[1][1] + tri_uv[2][1]) / 3.0,
        ];
        if point_in_trim_loops(centroid, loops) {
            faces.push(vec![tri_idx[0], tri_idx[1], tri_idx[2]]);
        }
        return Ok(());
    }
    if depth >= 12 || vertices.len() + 3 >= MAX_MESH_VERTICES {
        let centroid = [
            (tri_uv[0][0] + tri_uv[1][0] + tri_uv[2][0]) / 3.0,
            (tri_uv[0][1] + tri_uv[1][1] + tri_uv[2][1]) / 3.0,
        ];
        if point_in_trim_loops(centroid, loops) {
            faces.push(vec![tri_idx[0], tri_idx[1], tri_idx[2]]);
        }
        return Ok(());
    }
    let m01_uv = [
        0.5 * (tri_uv[0][0] + tri_uv[1][0]),
        0.5 * (tri_uv[0][1] + tri_uv[1][1]),
    ];
    let m12_uv = [
        0.5 * (tri_uv[1][0] + tri_uv[2][0]),
        0.5 * (tri_uv[1][1] + tri_uv[2][1]),
    ];
    let m20_uv = [
        0.5 * (tri_uv[2][0] + tri_uv[0][0]),
        0.5 * (tri_uv[2][1] + tri_uv[0][1]),
    ];
    let i01 = vertices.len();
    vertices.push(eval_nurbs_surface(surf, m01_uv[0], m01_uv[1])?);
    let i12 = vertices.len();
    vertices.push(eval_nurbs_surface(surf, m12_uv[0], m12_uv[1])?);
    let i20 = vertices.len();
    vertices.push(eval_nurbs_surface(surf, m20_uv[0], m20_uv[1])?);

    emit_trimmed_uv_triangle(
        surf,
        [tri_uv[0], m01_uv, m20_uv],
        [tri_idx[0], i01, i20],
        loops,
        depth + 1,
        vertices,
        faces,
    )?;
    emit_trimmed_uv_triangle(
        surf,
        [m01_uv, tri_uv[1], m12_uv],
        [i01, tri_idx[1], i12],
        loops,
        depth + 1,
        vertices,
        faces,
    )?;
    emit_trimmed_uv_triangle(
        surf,
        [m20_uv, m12_uv, tri_uv[2]],
        [i20, i12, tri_idx[2]],
        loops,
        depth + 1,
        vertices,
        faces,
    )?;
    emit_trimmed_uv_triangle(
        surf,
        [m01_uv, m12_uv, m20_uv],
        [i01, i12, i20],
        loops,
        depth + 1,
        vertices,
        faces,
    )?;
    Ok(())
}

fn tessellate_nurbs_surface(
    surf: &NurbsSurfaceData,
    tol: f64,
    angle_deg: f64,
) -> Result<MeshData, ObjExportError> {
    let tol_sq = tol * tol;
    let min_cos = angle_deg.to_radians().dcos();
    let max_samples = MAX_TESS_STEPS_PER_AXIS + 1;

    let mut u_params = seed_params_from_knots(&surf.knots_u, surf.domain_u);
    let mut v_params = seed_params_from_knots(&surf.knots_v, surf.domain_v);
    if u_params.len() > max_samples || v_params.len() > max_samples {
        return Err(ObjExportError::LimitExceeded(
            "surface knot seeds exceed MAX_TESS_STEPS_PER_AXIS".to_string(),
        ));
    }

    // Ensure at least two spans on non-planar curves if single span.
    if surf.degree_u > 1 && u_params.len() == 2 && u_params.len() < max_samples {
        let mid = 0.5 * (u_params[0] + u_params[1]);
        u_params.insert(1, mid);
    }
    if surf.degree_v > 1 && v_params.len() == 2 && v_params.len() < max_samples {
        let mid = 0.5 * (v_params[0] + v_params[1]);
        v_params.insert(1, mid);
    }

    let v_probe = v_params.clone();
    refine_surface_axis(surf, true, &mut u_params, &v_probe, tol_sq, min_cos)?;
    let u_probe = u_params.clone();
    refine_surface_axis(surf, false, &mut v_params, &u_probe, tol_sq, min_cos)?;
    refine_surface_cells_diagonal(surf, &mut u_params, &mut v_params, tol_sq)?;

    let nu = u_params.len();
    let nv = v_params.len();
    let mut vertices = Vec::with_capacity(nu * nv);
    for &v in &v_params {
        for &u in &u_params {
            vertices.push(eval_nurbs_surface(surf, u, v)?);
        }
    }

    let trim_polys = build_trim_polygons(&surf.trim_loops, tol)?;
    let mut faces = Vec::with_capacity(2 * nu.saturating_sub(1) * nv.saturating_sub(1));
    for j in 0..nv.saturating_sub(1) {
        for i in 0..nu.saturating_sub(1) {
            let i00 = j * nu + i;
            let i10 = j * nu + i + 1;
            let i11 = (j + 1) * nu + i + 1;
            let i01 = (j + 1) * nu + i;
            if trim_polys.is_empty() {
                faces.push(vec![i00, i10, i11]);
                faces.push(vec![i00, i11, i01]);
            } else if let (Some(&u0), Some(&u1), Some(&v0), Some(&v1)) = (
                u_params.get(i),
                u_params.get(i + 1),
                v_params.get(j),
                v_params.get(j + 1),
            ) {
                emit_trimmed_uv_triangle(
                    surf,
                    [[u0, v0], [u1, v0], [u1, v1]],
                    [i00, i10, i11],
                    &trim_polys,
                    0,
                    &mut vertices,
                    &mut faces,
                )?;
                emit_trimmed_uv_triangle(
                    surf,
                    [[u0, v0], [u1, v1], [u0, v1]],
                    [i00, i11, i01],
                    &trim_polys,
                    0,
                    &mut vertices,
                    &mut faces,
                )?;
            }
        }
    }
    if !trim_polys.is_empty() && faces.is_empty() {
        return Err(ObjExportError::LimitExceeded(
            "trimmed surface region could not be resolved within tessellation budget".to_string(),
        ));
    }

    Ok(MeshData { vertices, faces })
}

struct WriterState<'a> {
    out: String,
    eol: &'static str,
    sig_digits: u8,
    map_z_to_y: bool,
    next_v: usize,
    next_vp: usize,
    next_curv2: usize,
    stats: ObjExportStats,
    materials: &'a BTreeMap<[u64; 3], String>,
    max_obj_bytes: Option<usize>,
}

impl<'a> WriterState<'a> {
    fn check_budget(&self, extra: usize) -> Result<(), ObjExportError> {
        if let Some(limit) = self.max_obj_bytes {
            let needed = self.out.len().checked_add(extra).ok_or_else(|| {
                ObjExportError::LimitExceeded("OBJ output size overflows".to_string())
            })?;
            if needed > limit {
                return Err(ObjExportError::LimitExceeded(
                    "encoded OBJ/MTL payload exceeds budget".to_string(),
                ));
            }
        }
        Ok(())
    }

    fn push_str_checked(&mut self, s: &str) -> Result<(), ObjExportError> {
        self.check_budget(s.len())?;
        self.out.push_str(s);
        Ok(())
    }

    fn write_naming(
        &mut self,
        obj: &ExportObject,
        idx: usize,
        mode: NamingMode,
    ) -> Result<(), ObjExportError> {
        match mode {
            NamingMode::None => {}
            NamingMode::ObjectNames => {
                let fallback = format!("object_{idx}");
                let name = obj
                    .name
                    .as_deref()
                    .map(|n| sanitize_name(n, &fallback))
                    .unwrap_or(fallback);
                self.push_str_checked("o ")?;
                self.push_str_checked(&name)?;
                self.push_str_checked(self.eol)?;
            }
            NamingMode::LayerNames => {
                let layer = obj
                    .layer
                    .as_deref()
                    .map(|l| sanitize_name(l, "Default"))
                    .unwrap_or_else(|| "Default".to_string());
                self.push_str_checked("g ")?;
                self.push_str_checked(&layer)?;
                self.push_str_checked(self.eol)?;
            }
            NamingMode::Both => {
                let fallback = format!("object_{idx}");
                let name = obj
                    .name
                    .as_deref()
                    .map(|n| sanitize_name(n, &fallback))
                    .unwrap_or(fallback);
                let layer = obj
                    .layer
                    .as_deref()
                    .map(|l| sanitize_name(l, "Default"))
                    .unwrap_or_else(|| "Default".to_string());
                self.push_str_checked("o ")?;
                self.push_str_checked(&name)?;
                self.push_str_checked(self.eol)?;
                self.push_str_checked("g ")?;
                self.push_str_checked(&layer)?;
                self.push_str_checked(self.eol)?;
            }
        }
        Ok(())
    }

    fn write_usemtl(
        &mut self,
        obj: &ExportObject,
        export_mtl: bool,
        has_default_mat: bool,
    ) -> Result<(), ObjExportError> {
        if !export_mtl {
            return Ok(());
        }
        if let Some(color) = obj.color {
            if let Some(mat_name) = self.materials.get(&color.key()) {
                self.push_str_checked("usemtl ")?;
                self.push_str_checked(mat_name)?;
                self.push_str_checked(self.eol)?;
            }
        } else if has_default_mat {
            self.push_str_checked("usemtl default_mat")?;
            self.push_str_checked(self.eol)?;
        }
        Ok(())
    }

    fn write_v3(&mut self, p: [f64; 3]) -> Result<usize, ObjExportError> {
        let tp = transform_point(p, self.map_z_to_y);
        let sx = format_sig_figs(tp[0], self.sig_digits)?;
        let sy = format_sig_figs(tp[1], self.sig_digits)?;
        let sz = format_sig_figs(tp[2], self.sig_digits)?;
        let line = format!("v {sx} {sy} {sz}{}", self.eol);
        self.push_str_checked(&line)?;
        let id = self.next_v;
        self.next_v += 1;
        self.stats.vertex_count += 1;
        Ok(id)
    }

    fn write_v4(&mut self, cp: [f64; 4], rational: bool) -> Result<usize, ObjExportError> {
        let tp = transform_point([cp[0], cp[1], cp[2]], self.map_z_to_y);
        let sx = format_sig_figs(tp[0], self.sig_digits)?;
        let sy = format_sig_figs(tp[1], self.sig_digits)?;
        let sz = format_sig_figs(tp[2], self.sig_digits)?;
        let line = if rational {
            let sw = format_sig_figs(canonical_zero(cp[3]), self.sig_digits)?;
            format!("v {sx} {sy} {sz} {sw}{}", self.eol)
        } else {
            format!("v {sx} {sy} {sz}{}", self.eol)
        };
        self.push_str_checked(&line)?;
        let id = self.next_v;
        self.next_v += 1;
        self.stats.vertex_count += 1;
        Ok(id)
    }

    fn write_vp(&mut self, uv: [f64; 2], weight: Option<f64>) -> Result<usize, ObjExportError> {
        let su = format_param(uv[0])?;
        let sv = format_param(uv[1])?;
        let line = if let Some(w) = weight {
            let sw = format_param(w)?;
            format!("vp {su} {sv} {sw}{}", self.eol)
        } else {
            format!("vp {su} {sv}{}", self.eol)
        };
        self.push_str_checked(&line)?;
        let id = self.next_vp;
        self.next_vp += 1;
        Ok(id)
    }

    fn write_mesh(&mut self, mesh: &MeshData, weld_vertices: bool) -> Result<(), ObjExportError> {
        let owned;
        let active = if weld_vertices {
            owned = weld_polygon_mesh(mesh, WELD_COINCIDENCE_TOL)?;
            &owned
        } else {
            mesh
        };
        let base_v = self.next_v;
        for &v in &active.vertices {
            self.write_v3(v)?;
        }
        let mut line = String::with_capacity(64);
        for face in &active.faces {
            line.clear();
            line.push('f');
            for &local_idx in face {
                let global_idx = base_v + local_idx;
                let _ = write!(line, " {global_idx}");
            }
            line.push_str(self.eol);
            self.push_str_checked(&line)?;
            self.stats.face_count += 1;
        }
        Ok(())
    }

    fn write_polyline(
        &mut self,
        poly: &PolylineData,
        style: PolylineStyle,
    ) -> Result<(), ObjExportError> {
        let mut ids = Vec::with_capacity(poly.points.len());
        for &p in &poly.points {
            ids.push(self.write_v3(p)?);
        }
        if ids.is_empty() {
            return Ok(());
        }
        if poly.closed && ids.len() >= 2 {
            if let Some(&first) = ids.first() {
                ids.push(first);
            }
        }
        match style {
            PolylineStyle::Line => {
                self.push_str_checked("l")?;
                for id in &ids {
                    self.push_str_checked(&format!(" {id}"))?;
                }
                self.push_str_checked(self.eol)?;
            }
            PolylineStyle::Curve => {
                let count = ids.len();
                let u0 = format_param(0.0)?;
                let u1 = format_param((count - 1) as f64)?;
                self.push_str_checked("cstype bspline")?;
                self.push_str_checked(self.eol)?;
                self.push_str_checked("deg 1")?;
                self.push_str_checked(self.eol)?;
                self.push_str_checked(&format!("curv {u0} {u1}"))?;
                for id in &ids {
                    self.push_str_checked(&format!(" {id}"))?;
                }
                self.push_str_checked(self.eol)?;
                self.push_str_checked("parm u 0")?;
                for i in 0..count {
                    let k = format_param(i as f64)?;
                    self.push_str_checked(&format!(" {k}"))?;
                }
                let last_k = format_param((count - 1) as f64)?;
                self.push_str_checked(&format!(" {last_k}"))?;
                self.push_str_checked(self.eol)?;
                self.push_str_checked("end")?;
                self.push_str_checked(self.eol)?;
                self.stats.nurbs_curve_count += 1;
            }
        }
        Ok(())
    }

    fn write_nurbs_curve_exact(&mut self, curve: &NurbsCurveData) -> Result<(), ObjExportError> {
        let mut ids = Vec::with_capacity(curve.control_points.len());
        for &cp in &curve.control_points {
            ids.push(self.write_v4(cp, curve.rational)?);
        }
        self.push_str_checked(if curve.rational {
            "cstype rat bspline"
        } else {
            "cstype bspline"
        })?;
        self.push_str_checked(self.eol)?;
        self.push_str_checked(&format!("deg {}{}", curve.degree, self.eol))?;
        let u0 = format_param(curve.domain[0])?;
        let u1 = format_param(curve.domain[1])?;
        self.push_str_checked(&format!("curv {u0} {u1}"))?;
        for id in ids {
            self.push_str_checked(&format!(" {id}"))?;
        }
        self.push_str_checked(self.eol)?;
        self.push_str_checked("parm u")?;
        for &k in &curve.knots {
            let sk = format_param(k)?;
            self.push_str_checked(&format!(" {sk}"))?;
        }
        self.push_str_checked(self.eol)?;
        self.push_str_checked("end")?;
        self.push_str_checked(self.eol)?;
        self.stats.nurbs_curve_count += 1;
        Ok(())
    }

    fn write_trim_curv2(
        &mut self,
        trim_curve: &TrimCurveData,
        trim_mode: TrimMode,
        mesh_tol: f64,
    ) -> Result<(f64, f64, usize), ObjExportError> {
        match (trim_curve, trim_mode) {
            (TrimCurveData::Nurbs2d(c2), TrimMode::Curves) => {
                let mut vp_ids = Vec::with_capacity(c2.control_points.len());
                for &cp in &c2.control_points {
                    let w = if c2.rational { Some(cp[2]) } else { None };
                    vp_ids.push(self.write_vp([cp[0], cp[1]], w)?);
                }
                self.push_str_checked(if c2.rational {
                    "cstype rat bspline"
                } else {
                    "cstype bspline"
                })?;
                self.push_str_checked(self.eol)?;
                self.push_str_checked(&format!("deg {}{}", c2.degree, self.eol))?;
                self.push_str_checked("curv2")?;
                for id in vp_ids {
                    self.push_str_checked(&format!(" {id}"))?;
                }
                self.push_str_checked(self.eol)?;
                self.push_str_checked("parm u")?;
                for &k in &c2.knots {
                    let sk = format_param(k)?;
                    self.push_str_checked(&format!(" {sk}"))?;
                }
                self.push_str_checked(self.eol)?;
                self.push_str_checked("end")?;
                self.push_str_checked(self.eol)?;
                let curv2_id = self.next_curv2;
                self.next_curv2 += 1;
                Ok((c2.domain[0], c2.domain[1], curv2_id))
            }
            (TrimCurveData::Nurbs2d(c2), TrimMode::Polylines) => {
                let uv_tol = (mesh_tol * 0.1).clamp(1e-5, 1e-2);
                let pts = sample_nurbs_curve_2d_adaptive(c2, uv_tol)?;
                let (u0, u1, curv2_id) = self.write_trim_polyline2d(&pts)?;
                Ok((u0, u1, curv2_id))
            }
            (TrimCurveData::Polyline2d(pts), _) => self.write_trim_polyline2d(pts),
        }
    }

    fn write_trim_polyline2d(
        &mut self,
        pts: &[[f64; 2]],
    ) -> Result<(f64, f64, usize), ObjExportError> {
        let mut vp_ids = Vec::with_capacity(pts.len());
        for &p in pts {
            vp_ids.push(self.write_vp(p, None)?);
        }
        let n = vp_ids.len();
        self.push_str_checked("cstype bspline")?;
        self.push_str_checked(self.eol)?;
        self.push_str_checked("deg 1")?;
        self.push_str_checked(self.eol)?;
        self.push_str_checked("curv2")?;
        for id in vp_ids {
            self.push_str_checked(&format!(" {id}"))?;
        }
        self.push_str_checked(self.eol)?;
        self.push_str_checked("parm u 0")?;
        for i in 0..n {
            let sk = format_param(i as f64)?;
            self.push_str_checked(&format!(" {sk}"))?;
        }
        let last_k = format_param((n - 1) as f64)?;
        self.push_str_checked(&format!(" {last_k}"))?;
        self.push_str_checked(self.eol)?;
        self.push_str_checked("end")?;
        self.push_str_checked(self.eol)?;
        let curv2_id = self.next_curv2;
        self.next_curv2 += 1;
        Ok((0.0, (n - 1) as f64, curv2_id))
    }

    fn write_nurbs_surface_exact(
        &mut self,
        surf: &NurbsSurfaceData,
        trim_mode: TrimMode,
        mesh_tol: f64,
    ) -> Result<(), ObjExportError> {
        struct TrimLoopRef {
            is_hole: bool,
            curves: Vec<(f64, f64, usize)>,
        }
        let mut trim_refs: Vec<TrimLoopRef> = Vec::with_capacity(surf.trim_loops.len());
        for trim_loop in &surf.trim_loops {
            let mut loop_refs = Vec::with_capacity(trim_loop.curves.len());
            for tc in &trim_loop.curves {
                loop_refs.push(self.write_trim_curv2(tc, trim_mode, mesh_tol)?);
            }
            trim_refs.push(TrimLoopRef {
                is_hole: trim_loop.is_hole,
                curves: loop_refs,
            });
        }

        let mut cv_ids = Vec::with_capacity(surf.control_points.len());
        for &cp in &surf.control_points {
            cv_ids.push(self.write_v4(cp, surf.rational)?);
        }

        self.push_str_checked(if surf.rational {
            "cstype rat bspline"
        } else {
            "cstype bspline"
        })?;
        self.push_str_checked(self.eol)?;
        self.push_str_checked(&format!(
            "deg {} {}{}",
            surf.degree_u, surf.degree_v, self.eol
        ))?;
        let u0 = format_param(surf.domain_u[0])?;
        let u1 = format_param(surf.domain_u[1])?;
        let v0 = format_param(surf.domain_v[0])?;
        let v1 = format_param(surf.domain_v[1])?;
        self.push_str_checked(&format!("surf {u0} {u1} {v0} {v1}"))?;
        for id in cv_ids {
            self.push_str_checked(&format!(" {id}"))?;
        }
        self.push_str_checked(self.eol)?;

        self.push_str_checked("parm u")?;
        for &k in &surf.knots_u {
            let sk = format_param(k)?;
            self.push_str_checked(&format!(" {sk}"))?;
        }
        self.push_str_checked(self.eol)?;

        self.push_str_checked("parm v")?;
        for &k in &surf.knots_v {
            let sk = format_param(k)?;
            self.push_str_checked(&format!(" {sk}"))?;
        }
        self.push_str_checked(self.eol)?;

        for trim_ref in trim_refs {
            self.push_str_checked(if trim_ref.is_hole { "hole" } else { "trim" })?;
            for (tu0, tu1, cid) in trim_ref.curves {
                let s0 = format_param(tu0)?;
                let s1 = format_param(tu1)?;
                self.push_str_checked(&format!(" {s0} {s1} {cid}"))?;
            }
            self.push_str_checked(self.eol)?;
        }

        self.push_str_checked("end")?;
        self.push_str_checked(self.eol)?;
        self.stats.nurbs_surface_count += 1;
        Ok(())
    }
}

/// Exports `objects` into Wavefront OBJ (and optional MTL) byte buffers.
pub fn export_obj(
    objects: &[ExportObject],
    options: &ObjExportOptions,
) -> Result<ObjExportOutput, ObjExportError> {
    export_obj_with_budget(objects, options, None)
}

/// Exports `objects` into Wavefront OBJ (and optional MTL) byte buffers while
/// enforcing an optional combined payload limit during serialization.
pub fn export_obj_with_budget(
    objects: &[ExportObject],
    options: &ObjExportOptions,
    max_payload_bytes: Option<usize>,
) -> Result<ObjExportOutput, ObjExportError> {
    options.validate()?;
    if objects.is_empty() {
        return Err(ObjExportError::EmptyInput);
    }
    if objects.len() > MAX_EXPORT_OBJECTS {
        return Err(ObjExportError::LimitExceeded(
            "object count exceeds MAX_EXPORT_OBJECTS".to_string(),
        ));
    }
    for obj in objects {
        validate_object(obj)?;
    }

    let eol = options.line_endings.as_str();
    let mut materials: BTreeMap<[u64; 3], String> = BTreeMap::new();
    let mut material_entries: Vec<(String, ObjColor)> = Vec::new();
    if options.export_mtl {
        for obj in objects {
            if let Some(color) = obj.color {
                let key = color.key();
                if let std::collections::btree_map::Entry::Vacant(e) = materials.entry(key) {
                    let mat_name = format!("mat_{}", material_entries.len());
                    e.insert(mat_name.clone());
                    material_entries.push((mat_name, color));
                }
            }
        }
    }
    let has_default_mat = options.export_mtl
        && !material_entries.is_empty()
        && objects.iter().any(|o| o.color.is_none());
    if has_default_mat {
        material_entries.push((
            "default_mat".to_string(),
            ObjColor {
                r: 0.8,
                g: 0.8,
                b: 0.8,
            },
        ));
    }

    let mtl_filename = if options.export_mtl {
        Some(
            options
                .mtl_filename
                .as_deref()
                .map(str::trim)
                .unwrap_or("materials.mtl")
                .to_string(),
        )
    } else {
        None
    };

    let mtl_bytes = if let Some(_name) = &mtl_filename {
        let mut mtl = String::new();
        mtl.push_str("# Narwhal 3D MTL");
        mtl.push_str(eol);
        for (mat_name, color) in &material_entries {
            let sr = format_sig_figs(canonical_zero(color.r), options.significant_digits)?;
            let sg = format_sig_figs(canonical_zero(color.g), options.significant_digits)?;
            let sb = format_sig_figs(canonical_zero(color.b), options.significant_digits)?;
            mtl.push_str("newmtl ");
            mtl.push_str(mat_name);
            mtl.push_str(eol);
            mtl.push_str("Ka 0 0 0");
            mtl.push_str(eol);
            mtl.push_str("Kd ");
            mtl.push_str(&sr);
            mtl.push(' ');
            mtl.push_str(&sg);
            mtl.push(' ');
            mtl.push_str(&sb);
            mtl.push_str(eol);
            mtl.push_str("Ks 0 0 0");
            mtl.push_str(eol);
            mtl.push_str("d 1");
            mtl.push_str(eol);
            mtl.push_str("illum 1");
            mtl.push_str(eol);
            if let Some(limit) = max_payload_bytes {
                if mtl.len() > limit {
                    return Err(ObjExportError::LimitExceeded(
                        "encoded MTL payload exceeds budget".to_string(),
                    ));
                }
            }
        }
        Some(mtl.into_bytes())
    } else {
        None
    };

    let remaining_budget = max_payload_bytes
        .map(|limit| {
            limit
                .checked_sub(mtl_bytes.as_ref().map_or(0, Vec::len))
                .ok_or_else(|| {
                    ObjExportError::LimitExceeded("encoded MTL payload exceeds budget".to_string())
                })
        })
        .transpose()?;

    let mut state = WriterState {
        out: String::new(),
        eol,
        sig_digits: options.significant_digits,
        map_z_to_y: options.map_z_to_y,
        next_v: 1,
        next_vp: 1,
        next_curv2: 1,
        stats: ObjExportStats {
            object_count: objects.len(),
            material_count: material_entries.len(),
            ..ObjExportStats::default()
        },
        materials: &materials,
        max_obj_bytes: remaining_budget,
    };

    state.push_str_checked("# Narwhal 3D")?;
    state.push_str_checked(eol)?;
    if let Some(mtl_name) = &mtl_filename {
        state.push_str_checked("mtllib ")?;
        state.push_str_checked(mtl_name)?;
        state.push_str_checked(eol)?;
    }

    for (idx, obj) in objects.iter().enumerate() {
        state.write_naming(obj, idx + 1, options.naming_mode)?;
        state.write_usemtl(obj, options.export_mtl, has_default_mat)?;
        match (&obj.geometry, options.geometry_mode) {
            (ExportGeometry::Mesh(mesh), _) => {
                state.write_mesh(mesh, options.weld_vertices)?;
            }
            (ExportGeometry::Polyline(poly), _) => {
                state.write_polyline(poly, options.polyline_style)?;
            }
            (ExportGeometry::NurbsCurve(curve), GeometryMode::Nurbs) => {
                state.write_nurbs_curve_exact(curve)?;
            }
            (ExportGeometry::NurbsCurve(curve), GeometryMode::Mesh) => {
                let pts = sample_nurbs_curve_3d_adaptive(
                    curve,
                    options.mesh_tolerance,
                    options.mesh_angle_deg,
                )?;
                let poly = PolylineData {
                    points: pts,
                    closed: false,
                };
                state.write_polyline(&poly, options.polyline_style)?;
            }
            (ExportGeometry::NurbsSurface(surf), GeometryMode::Nurbs) => {
                state.write_nurbs_surface_exact(surf, options.trim_mode, options.mesh_tolerance)?;
            }
            (ExportGeometry::NurbsSurface(surf), GeometryMode::Mesh) => {
                let mesh =
                    tessellate_nurbs_surface(surf, options.mesh_tolerance, options.mesh_angle_deg)?;
                state.write_mesh(&mesh, options.weld_vertices)?;
            }
        }
    }

    Ok(ObjExportOutput {
        obj_bytes: state.out.into_bytes(),
        mtl_bytes,
        mtl_filename,
        stats: state.stats,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sig_figs_formats_cleanly_without_trailing_garbage() {
        assert_eq!(format_sig_figs(1.23456789, 6).ok(), Some("1.23457".into()));
        assert_eq!(format_sig_figs(-0.0, 6).ok(), Some("0".into()));
        assert_eq!(format_sig_figs(100.0, 6).ok(), Some("100".into()));
        assert_eq!(
            format_sig_figs(0.0000123456789, 6).ok(),
            Some("1.23457e-05".into())
        );
        assert!(format_sig_figs(1.0, 0).is_err());
        assert!(format_sig_figs(1.0, 17).is_err());
        assert!(format_sig_figs(f64::NAN, 6).is_err());
    }

    #[test]
    fn map_z_to_y_is_right_handed() {
        assert_eq!(transform_point([0.0, 0.0, 1.0], true), [0.0, 1.0, 0.0]);
        assert_eq!(transform_point([0.0, 1.0, 0.0], true), [0.0, 0.0, -1.0]);
        assert_eq!(transform_point([1.0, 2.0, 3.0], true), [1.0, 3.0, -2.0]);
        assert_eq!(transform_point([1.0, 2.0, 3.0], false), [1.0, 2.0, 3.0]);
    }
}
