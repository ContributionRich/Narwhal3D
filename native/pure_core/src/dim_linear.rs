//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure linear dimension computation, exact endpoint extraction, annotation
//! style table, display formatting via `unitformat`, and lossless record
//! round-trip serialization (#958).
//!
//! Measurements are computed in the active construction plane (`DimPlane`) from
//! exact world coordinates or exact curve/edge definitions (never from display
//! meshes or tessellated proxies). The unrounded `f64` measurement is stored
//! verbatim; rounding happens solely at text formatting time via `unitformat`.

use crate::cplane::{cross, dot, normalize};
use crate::detmath::DetMath;
use crate::nearest::Nurbs;
use crate::unitformat::{format_checked, parse_mode, DisplayMode, UnitFormatError};

const ORTHO_TOL: f64 = 1.0e-6;
const RECORD_MAGIC: &[u8; 8] = b"NWDIML01";
const TABLE_MAGIC: &[u8; 8] = b"NWDIMT01";
const RECORD_VERSION: u32 = 1;
const MAX_STRING_BYTES: usize = 16_384;
const MAX_STYLES: usize = 4_096;
const MAX_DIMS: usize = 65_536;
const MAX_NURBS_KNOTS: usize = 65_536;
const MAX_NURBS_CVS: usize = 65_536;

/// Typed errors for linear dimension computation, style lookup, and encoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DimLinearError {
    NonFiniteInput(&'static str),
    DegeneratePlane(&'static str),
    NonOrthonormalPlane,
    LeftHandedPlane,
    TessellationNotAllowed,
    InvalidExactCurve(&'static str),
    InvalidStyle(&'static str),
    UnknownStyle(String),
    DuplicateStyle(String),
    FormatFailed(String),
    LimitExceeded(&'static str),
    CorruptRecord(&'static str),
}

impl From<UnitFormatError> for DimLinearError {
    fn from(err: UnitFormatError) -> Self {
        let msg = match err {
            UnitFormatError::UnsupportedMode(mode) => format!("unsupported display mode: {mode}"),
            UnitFormatError::PrecisionOutOfRange { mode, value } => {
                format!("precision {value} out of range for {mode:?}")
            }
            UnitFormatError::NanNotConvertible => "cannot convert NaN to integer".to_owned(),
            UnitFormatError::InvalidOperation => "invalid decimal format operation".to_owned(),
        };
        Self::FormatFailed(msg)
    }
}

/// Construction plane frame with validated orthonormal right-handed axes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DimPlane {
    pub origin: [f64; 3],
    pub x_axis: [f64; 3],
    pub y_axis: [f64; 3],
    pub z_axis: [f64; 3],
}

impl DimPlane {
    /// World XY plane at the origin.
    pub const WORLD_TOP: Self = Self {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };

    /// Validate and normalize `(origin, x_axis, y_axis, z_axis)` into a right-handed frame.
    pub fn new(
        origin: [f64; 3],
        x_axis: [f64; 3],
        y_axis: [f64; 3],
        z_axis: [f64; 3],
    ) -> Result<Self, DimLinearError> {
        if !finite3(origin) || !finite3(x_axis) || !finite3(y_axis) || !finite3(z_axis) {
            return Err(DimLinearError::NonFiniteInput("construction plane"));
        }
        let x = normalize(x_axis).ok_or(DimLinearError::DegeneratePlane("x_axis"))?;
        let y = normalize(y_axis).ok_or(DimLinearError::DegeneratePlane("y_axis"))?;
        let z = normalize(z_axis).ok_or(DimLinearError::DegeneratePlane("z_axis"))?;
        let xy = dot(x, y).ok_or(DimLinearError::NonFiniteInput("plane dot"))?;
        let xz = dot(x, z).ok_or(DimLinearError::NonFiniteInput("plane dot"))?;
        let yz = dot(y, z).ok_or(DimLinearError::NonFiniteInput("plane dot"))?;
        if xy.abs() > ORTHO_TOL || xz.abs() > ORTHO_TOL || yz.abs() > ORTHO_TOL {
            return Err(DimLinearError::NonOrthonormalPlane);
        }
        let cross_xy = cross(x, y).ok_or(DimLinearError::DegeneratePlane("cross(x, y)"))?;
        let handed = dot(cross_xy, z).ok_or(DimLinearError::NonFiniteInput("handedness"))?;
        if handed <= 0.0 {
            return Err(DimLinearError::LeftHandedPlane);
        }
        Ok(Self {
            origin,
            x_axis: x,
            y_axis: y,
            z_axis: z,
        })
    }

    /// Validate that `self` already has unit-length, mutually orthogonal, right-handed axes
    /// without altering the stored axis coordinates.
    pub fn is_unit_orthonormal(&self) -> Result<(), DimLinearError> {
        if !finite3(self.origin)
            || !finite3(self.x_axis)
            || !finite3(self.y_axis)
            || !finite3(self.z_axis)
        {
            return Err(DimLinearError::NonFiniteInput("construction plane"));
        }
        for (axis, label) in [
            (self.x_axis, "x_axis"),
            (self.y_axis, "y_axis"),
            (self.z_axis, "z_axis"),
        ] {
            let sq = dot(axis, axis).ok_or(DimLinearError::NonFiniteInput(label))?;
            if (sq - 1.0).abs() > ORTHO_TOL {
                return Err(DimLinearError::NonOrthonormalPlane);
            }
        }
        let xy =
            dot(self.x_axis, self.y_axis).ok_or(DimLinearError::NonFiniteInput("plane dot"))?;
        let xz =
            dot(self.x_axis, self.z_axis).ok_or(DimLinearError::NonFiniteInput("plane dot"))?;
        let yz =
            dot(self.y_axis, self.z_axis).ok_or(DimLinearError::NonFiniteInput("plane dot"))?;
        if xy.abs() > ORTHO_TOL || xz.abs() > ORTHO_TOL || yz.abs() > ORTHO_TOL {
            return Err(DimLinearError::NonOrthonormalPlane);
        }
        let cross_xy = cross(self.x_axis, self.y_axis)
            .ok_or(DimLinearError::DegeneratePlane("cross(x, y)"))?;
        let handed =
            dot(cross_xy, self.z_axis).ok_or(DimLinearError::NonFiniteInput("handedness"))?;
        if handed <= 0.0 {
            return Err(DimLinearError::LeftHandedPlane);
        }
        Ok(())
    }

    /// Construct a plane rotated around world Z by `angle_rad` at `origin`.
    pub fn rotated_z(origin: [f64; 3], angle_rad: f64) -> Result<Self, DimLinearError> {
        if !finite3(origin) || !angle_rad.is_finite() {
            return Err(DimLinearError::NonFiniteInput("rotated_z"));
        }
        let (sin_a, cos_a) = angle_rad.dsin_cos();
        Self::new(
            origin,
            [cos_a, sin_a, 0.0],
            [-sin_a, cos_a, 0.0],
            [0.0, 0.0, 1.0],
        )
    }

    /// Project a 3D world point into construction-plane coordinates `(u, v, w)`.
    pub fn project(&self, point: [f64; 3]) -> Result<[f64; 3], DimLinearError> {
        if !finite3(point) {
            return Err(DimLinearError::NonFiniteInput("world point"));
        }
        let d = sub3(point, self.origin);
        let u = dot(d, self.x_axis).ok_or(DimLinearError::NonFiniteInput("u projection"))?;
        let v = dot(d, self.y_axis).ok_or(DimLinearError::NonFiniteInput("v projection"))?;
        let w = dot(d, self.z_axis).ok_or(DimLinearError::NonFiniteInput("w projection"))?;
        Ok([u, v, w])
    }

    /// Map construction-plane coordinates `(u, v, w)` back into world space.
    pub fn unproject(&self, uvw: [f64; 3]) -> Result<[f64; 3], DimLinearError> {
        if !finite3(uvw) {
            return Err(DimLinearError::NonFiniteInput("plane coordinates"));
        }
        let [u, v, w] = uvw;
        let [ox, oy, oz] = self.origin;
        let [xx, xy, xz] = self.x_axis;
        let [yx, yy, yz] = self.y_axis;
        let [zx, zy, zz] = self.z_axis;
        let out = [
            ox + xx * u + yx * v + zx * w,
            oy + xy * u + yy * v + zy * w,
            oz + xz * u + yz * v + zz * w,
        ];
        if !finite3(out) {
            return Err(DimLinearError::NonFiniteInput("unprojected world point"));
        }
        Ok(out)
    }
}

/// Linear dimension measurement orientation in the construction plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DimOrientation {
    /// Measured along the construction plane X axis (`|u2 - u1|`).
    Horizontal,
    /// Measured along the construction plane Y axis (`|v2 - v1|`).
    Vertical,
}

/// Named annotation / dimension style controlling display formatting and scale.
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotationStyle {
    pub name: String,
    pub display_mode: DisplayMode,
    pub precision: i64,
    pub text_height: f64,
    pub dim_scale: f64,
    pub arrow_size: f64,
    pub ext_offset: f64,
    pub ext_extension: f64,
    pub prefix: String,
    pub suffix: String,
}

impl AnnotationStyle {
    /// Default decimal style with 2 displayed decimal places.
    pub fn default_style() -> Self {
        Self {
            name: "Default".to_owned(),
            display_mode: DisplayMode::Decimal,
            precision: 2,
            text_height: 2.5,
            dim_scale: 1.0,
            arrow_size: 2.5,
            ext_offset: 1.0,
            ext_extension: 1.5,
            prefix: String::new(),
            suffix: String::new(),
        }
    }

    /// Validate all style bounds and verify `unitformat` accepts the mode/precision pair.
    pub fn validate(&self) -> Result<(), DimLinearError> {
        let trimmed = self.name.trim();
        if trimmed.is_empty() || trimmed != self.name || self.name.len() > MAX_STRING_BYTES {
            return Err(DimLinearError::InvalidStyle("style name"));
        }
        if self.prefix.len() > MAX_STRING_BYTES || self.suffix.len() > MAX_STRING_BYTES {
            return Err(DimLinearError::LimitExceeded("prefix/suffix"));
        }
        if !self.text_height.is_finite() || self.text_height <= 0.0 {
            return Err(DimLinearError::InvalidStyle("text_height"));
        }
        if !self.dim_scale.is_finite() || self.dim_scale <= 0.0 {
            return Err(DimLinearError::InvalidStyle("dim_scale"));
        }
        if !self.arrow_size.is_finite() || self.arrow_size < 0.0 {
            return Err(DimLinearError::InvalidStyle("arrow_size"));
        }
        if !self.ext_offset.is_finite() || self.ext_offset < 0.0 {
            return Err(DimLinearError::InvalidStyle("ext_offset"));
        }
        if !self.ext_extension.is_finite() || self.ext_extension < 0.0 {
            return Err(DimLinearError::InvalidStyle("ext_extension"));
        }
        // Validate mode/precision pair via `unitformat` itself.
        let _ = format_checked(0.0, self.display_mode, self.precision)?;
        Ok(())
    }

    /// Format a measured length using `unitformat` and wrap with style prefix/suffix.
    pub fn format_measurement(&self, value: f64) -> Result<String, DimLinearError> {
        self.validate()?;
        if !value.is_finite() {
            return Err(DimLinearError::NonFiniteInput("measured value"));
        }
        let body = format_checked(value, self.display_mode, self.precision)?;
        Ok(format!("{}{}{}", self.prefix, body, self.suffix))
    }
}

/// Document-local table of named annotation styles.
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotationStyleTable {
    styles: Vec<AnnotationStyle>,
    default_name: String,
}

impl Default for AnnotationStyleTable {
    fn default() -> Self {
        Self::new()
    }
}

impl AnnotationStyleTable {
    /// Create a style table initialized with `"Default"`.
    pub fn new() -> Self {
        let default = AnnotationStyle::default_style();
        let default_name = default.name.clone();
        Self {
            styles: vec![default],
            default_name,
        }
    }

    /// Insert a new style (rejecting duplicates by ASCII-case-insensitive name).
    pub fn insert(&mut self, style: AnnotationStyle) -> Result<(), DimLinearError> {
        style.validate()?;
        if self.styles.len() >= MAX_STYLES {
            return Err(DimLinearError::LimitExceeded("annotation styles"));
        }
        if self.get_by_name(&style.name).is_some() {
            return Err(DimLinearError::DuplicateStyle(style.name));
        }
        self.styles.push(style);
        Ok(())
    }

    /// Look up a style by name (exact first, then ASCII-case-insensitive).
    pub fn get_by_name(&self, name: &str) -> Option<&AnnotationStyle> {
        let trimmed = name.trim();
        self.styles.iter().find(|s| s.name == trimmed).or_else(|| {
            self.styles
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(trimmed))
        })
    }

    /// Default style name.
    pub fn default_name(&self) -> &str {
        &self.default_name
    }

    /// All registered styles in insertion order.
    pub fn styles(&self) -> &[AnnotationStyle] {
        &self.styles
    }
}

/// Exact geometric object source for the `Object` option.
///
/// Display meshes and tessellation proxies are explicitly refused so measurements
/// always come from exact analytic or NURBS geometry.
#[derive(Clone, Debug, PartialEq)]
pub enum ExactObjectSource {
    /// Exact line segment or linear B-rep master edge.
    Line { start: [f64; 3], end: [f64; 3] },
    /// Exact NURBS curve or master edge evaluated at its domain (or edge trim) endpoints.
    NurbsCurve {
        order: usize,
        knots: Vec<f64>,
        /// Homogeneous control points `(x * w, y * w, z * w, w)`.
        cvs: Vec<f64>,
        rational: bool,
        /// Optional B-rep edge parameter sub-interval `[t0, t1]` within the curve domain.
        trim_domain: Option<[f64; 2]>,
    },
    /// Exact circular arc segment evaluated analytically in its plane.
    CircularArc {
        plane: DimPlane,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
    },
    /// Tessellation / display mesh proxy: explicitly rejected.
    DisplayMeshProxy,
}

/// Extract exact 3D start and end points from an exact geometric object.
pub fn extract_exact_endpoints(
    source: &ExactObjectSource,
) -> Result<([f64; 3], [f64; 3]), DimLinearError> {
    match source {
        ExactObjectSource::DisplayMeshProxy => Err(DimLinearError::TessellationNotAllowed),
        ExactObjectSource::Line { start, end } => {
            if !finite3(*start) || !finite3(*end) {
                return Err(DimLinearError::NonFiniteInput("exact line endpoints"));
            }
            Ok((*start, *end))
        }
        ExactObjectSource::NurbsCurve {
            order,
            knots,
            cvs,
            rational,
            trim_domain,
        } => {
            if knots.len() > MAX_NURBS_KNOTS || cvs.len() > MAX_NURBS_CVS.saturating_mul(4) {
                return Err(DimLinearError::LimitExceeded("nurbs curve"));
            }
            if !knots.iter().all(|v| v.is_finite()) || !cvs.iter().all(|v| v.is_finite()) {
                return Err(DimLinearError::NonFiniteInput("nurbs curve data"));
            }
            let nurbs = Nurbs::new(*order, knots, cvs, *rational)
                .ok_or(DimLinearError::InvalidExactCurve("invalid NURBS curve"))?;
            let (dom_t0, dom_t1) = nurbs.domain();
            let (t0, t1) = match trim_domain {
                Some([a, b]) => {
                    if !a.is_finite() || !b.is_finite() || *a >= *b || *a < dom_t0 || *b > dom_t1 {
                        return Err(DimLinearError::InvalidExactCurve(
                            "NURBS trim domain out of curve bounds",
                        ));
                    }
                    (*a, *b)
                }
                None => (dom_t0, dom_t1),
            };
            let p1 = nurbs.point(t0);
            let p2 = nurbs.point(t1);
            if !finite3(p1) || !finite3(p2) {
                return Err(DimLinearError::InvalidExactCurve(
                    "NURBS endpoint evaluation failed",
                ));
            }
            Ok((p1, p2))
        }
        ExactObjectSource::CircularArc {
            plane,
            radius,
            start_angle,
            end_angle,
        } => {
            let valid_plane =
                DimPlane::new(plane.origin, plane.x_axis, plane.y_axis, plane.z_axis)?;
            if !radius.is_finite() || !start_angle.is_finite() || !end_angle.is_finite() {
                return Err(DimLinearError::NonFiniteInput("circular arc"));
            }
            if *radius <= 0.0 {
                return Err(DimLinearError::InvalidExactCurve(
                    "circular arc radius must be positive",
                ));
            }
            let (s0, c0) = start_angle.dsin_cos();
            let (s1, c1) = end_angle.dsin_cos();
            let p1 = valid_plane.unproject([radius * c0, radius * s0, 0.0])?;
            let p2 = valid_plane.unproject([radius * c1, radius * s1, 0.0])?;
            Ok((p1, p2))
        }
    }
}

/// Complete linear dimension object stored in the document.
#[derive(Clone, Debug, PartialEq)]
pub struct LinearDimension {
    pub plane: DimPlane,
    pub origin_1: [f64; 3],
    pub origin_2: [f64; 3],
    pub dim_line_location: [f64; 3],
    pub orientation: DimOrientation,
    /// Exact unrounded distance measured along the chosen CPlane axis.
    pub measured_value: f64,
    pub style: AnnotationStyle,
    pub layer_name: String,
}

impl LinearDimension {
    /// Format the stored exact measurement for display using the attached style.
    pub fn formatted_text(&self) -> Result<String, DimLinearError> {
        self.style.format_measurement(self.measured_value)
    }

    /// Exact world-space dimension line endpoints `(d1, d2)` in the dimension's CPlane.
    pub fn dimension_line_endpoints(&self) -> Result<([f64; 3], [f64; 3]), DimLinearError> {
        let [u1, v1, _] = self.plane.project(self.origin_1)?;
        let [u2, v2, _] = self.plane.project(self.origin_2)?;
        let [ul, vl, _] = self.plane.project(self.dim_line_location)?;
        let (a, b) = match self.orientation {
            DimOrientation::Horizontal => ([u1, vl, 0.0], [u2, vl, 0.0]),
            DimOrientation::Vertical => ([ul, v1, 0.0], [ul, v2, 0.0]),
        };
        Ok((self.plane.unproject(a)?, self.plane.unproject(b)?))
    }

    /// Validate all fields on the dimension record, including unit-orthonormal plane,
    /// geometric measurement consistency, and formatability.
    pub fn validate(&self) -> Result<(), DimLinearError> {
        self.plane.is_unit_orthonormal()?;
        if !finite3(self.origin_1)
            || !finite3(self.origin_2)
            || !finite3(self.dim_line_location)
            || !self.measured_value.is_finite()
        {
            return Err(DimLinearError::NonFiniteInput("linear dimension"));
        }
        if self.measured_value < 0.0 {
            return Err(DimLinearError::InvalidExactCurve(
                "measured_value must be non-negative",
            ));
        }
        let [u1, v1, _] = self.plane.project(self.origin_1)?;
        let [u2, v2, _] = self.plane.project(self.origin_2)?;
        let expected = match self.orientation {
            DimOrientation::Horizontal => (u2 - u1).abs(),
            DimOrientation::Vertical => (v2 - v1).abs(),
        };
        let tol = 1.0e-12 * expected.max(1.0);
        if (self.measured_value - expected).abs() > tol {
            return Err(DimLinearError::InvalidExactCurve(
                "measured_value disagrees with projected geometry",
            ));
        }
        if self.layer_name.trim().is_empty() || self.layer_name.len() > MAX_STRING_BYTES {
            return Err(DimLinearError::InvalidStyle("layer_name"));
        }
        self.style.validate()?;
        let _ = self.style.format_measurement(self.measured_value)?;
        Ok(())
    }
}

/// Choose horizontal vs vertical orientation from the CPlane `(u, v)` projection
/// of the two extension origins and the dimension-line location.
pub fn decide_orientation(u1: f64, v1: f64, u2: f64, v2: f64, ul: f64, vl: f64) -> DimOrientation {
    let u_min = u1.min(u2);
    let u_max = u1.max(u2);
    let v_min = v1.min(v2);
    let v_max = v1.max(v2);

    let du_out = (ul - u_max).max(u_min - ul).max(0.0);
    let dv_out = (vl - v_max).max(v_min - vl).max(0.0);

    if dv_out > du_out {
        return DimOrientation::Horizontal;
    }
    if du_out > dv_out {
        return DimOrientation::Vertical;
    }

    let u_mid = 0.5 * (u_min + u_max);
    let v_mid = 0.5 * (v_min + v_max);
    if (vl - v_mid).abs() >= (ul - u_mid).abs() {
        DimOrientation::Horizontal
    } else {
        DimOrientation::Vertical
    }
}

/// Compute a `LinearDimension` in `plane` from two 3D origins and a 3D dimension-line location.
///
/// The stored `measured_value` is the exact unrounded distance `|u2 - u1|` (Horizontal) or
/// `|v2 - v1|` (Vertical) in `plane`.
pub fn compute_linear_dimension(
    plane: &DimPlane,
    origin_1: [f64; 3],
    origin_2: [f64; 3],
    dim_line_location: [f64; 3],
    style: &AnnotationStyle,
    layer_name: &str,
) -> Result<LinearDimension, DimLinearError> {
    let valid_plane = DimPlane::new(plane.origin, plane.x_axis, plane.y_axis, plane.z_axis)?;
    style.validate()?;
    if layer_name.trim().is_empty() || layer_name.len() > MAX_STRING_BYTES {
        return Err(DimLinearError::InvalidStyle("layer_name"));
    }

    let [u1, v1, _] = valid_plane.project(origin_1)?;
    let [u2, v2, _] = valid_plane.project(origin_2)?;
    let [ul, vl, _] = valid_plane.project(dim_line_location)?;

    let orientation = decide_orientation(u1, v1, u2, v2, ul, vl);
    let measured_value = match orientation {
        DimOrientation::Horizontal => (u2 - u1).abs(),
        DimOrientation::Vertical => (v2 - v1).abs(),
    };
    if !measured_value.is_finite() {
        return Err(DimLinearError::NonFiniteInput("measured_value"));
    }

    let dim = LinearDimension {
        plane: valid_plane,
        origin_1,
        origin_2,
        dim_line_location,
        orientation,
        measured_value,
        style: style.clone(),
        layer_name: layer_name.to_owned(),
    };
    dim.validate()?;
    Ok(dim)
}

/// Encode a single `LinearDimension` losslessly (preserving exact IEEE-754 bits).
pub fn encode_record(dim: &LinearDimension) -> Result<Vec<u8>, DimLinearError> {
    dim.validate()?;
    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(RECORD_MAGIC);
    out.extend_from_slice(&RECORD_VERSION.to_le_bytes());
    write_dim_body(&mut out, dim)?;
    Ok(out)
}

/// Decode a single `LinearDimension` from bytes emitted by `encode_record`.
pub fn decode_record(bytes: &[u8]) -> Result<LinearDimension, DimLinearError> {
    let mut cursor = ByteReader::new(bytes);
    let magic = cursor.take_exact(RECORD_MAGIC.len())?;
    if magic != RECORD_MAGIC {
        return Err(DimLinearError::CorruptRecord("bad magic"));
    }
    let version = cursor.read_u32()?;
    if version != RECORD_VERSION {
        return Err(DimLinearError::CorruptRecord("unsupported version"));
    }
    let dim = read_dim_body(&mut cursor)?;
    if !cursor.is_empty() {
        return Err(DimLinearError::CorruptRecord("trailing bytes"));
    }
    dim.validate()?;
    Ok(dim)
}

/// Encode an `AnnotationStyleTable` and a slice of `LinearDimension`s losslessly.
pub fn encode_document_table(
    styles: &AnnotationStyleTable,
    dimensions: &[LinearDimension],
) -> Result<Vec<u8>, DimLinearError> {
    if styles.styles.len() > MAX_STYLES {
        return Err(DimLinearError::LimitExceeded("annotation styles"));
    }
    if dimensions.len() > MAX_DIMS {
        return Err(DimLinearError::LimitExceeded("linear dimensions"));
    }
    let mut out = Vec::with_capacity(512);
    out.extend_from_slice(TABLE_MAGIC);
    out.extend_from_slice(&RECORD_VERSION.to_le_bytes());
    write_str(&mut out, &styles.default_name)?;
    out.extend_from_slice(&(styles.styles.len() as u32).to_le_bytes());
    for style in &styles.styles {
        style.validate()?;
        write_style(&mut out, style)?;
    }
    out.extend_from_slice(&(dimensions.len() as u32).to_le_bytes());
    for dim in dimensions {
        dim.validate()?;
        write_dim_body(&mut out, dim)?;
    }
    Ok(out)
}

/// Decode an `AnnotationStyleTable` and `Vec<LinearDimension>` from `encode_document_table`.
pub fn decode_document_table(
    bytes: &[u8],
) -> Result<(AnnotationStyleTable, Vec<LinearDimension>), DimLinearError> {
    let mut cursor = ByteReader::new(bytes);
    let magic = cursor.take_exact(TABLE_MAGIC.len())?;
    if magic != TABLE_MAGIC {
        return Err(DimLinearError::CorruptRecord("bad table magic"));
    }
    let version = cursor.read_u32()?;
    if version != RECORD_VERSION {
        return Err(DimLinearError::CorruptRecord("unsupported table version"));
    }
    let default_name = cursor.read_str()?;
    let style_count = cursor.read_u32()? as usize;
    if style_count == 0 || style_count > MAX_STYLES {
        return Err(DimLinearError::CorruptRecord("invalid style count"));
    }
    let mut styles = Vec::with_capacity(style_count);
    for _ in 0..style_count {
        let style = read_style(&mut cursor)?;
        style.validate()?;
        if styles
            .iter()
            .any(|existing: &AnnotationStyle| existing.name.eq_ignore_ascii_case(&style.name))
        {
            return Err(DimLinearError::DuplicateStyle(style.name));
        }
        styles.push(style);
    }
    if !styles.iter().any(|s| s.name == default_name) {
        return Err(DimLinearError::CorruptRecord("missing default style"));
    }
    let dim_count = cursor.read_u32()? as usize;
    if dim_count > MAX_DIMS {
        return Err(DimLinearError::CorruptRecord("invalid dimension count"));
    }
    let mut dimensions = Vec::with_capacity(dim_count);
    for _ in 0..dim_count {
        let dim = read_dim_body(&mut cursor)?;
        dim.validate()?;
        dimensions.push(dim);
    }
    if !cursor.is_empty() {
        return Err(DimLinearError::CorruptRecord("trailing table bytes"));
    }
    Ok((
        AnnotationStyleTable {
            styles,
            default_name,
        },
        dimensions,
    ))
}

/// Resolve a display mode name using `unitformat::parse_mode`.
pub fn resolve_display_mode(name: &str) -> Result<DisplayMode, DimLinearError> {
    Ok(parse_mode(name)?)
}

#[inline]
fn finite3(v: [f64; 3]) -> bool {
    let [a, b, c] = v;
    a.is_finite() && b.is_finite() && c.is_finite()
}

#[inline]
fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    let [ax, ay, az] = a;
    let [bx, by, bz] = b;
    [ax - bx, ay - by, az - bz]
}

fn write_f64(out: &mut Vec<u8>, v: f64) {
    out.extend_from_slice(&v.to_bits().to_le_bytes());
}

fn write_point3(out: &mut Vec<u8>, p: [f64; 3]) {
    let [x, y, z] = p;
    write_f64(out, x);
    write_f64(out, y);
    write_f64(out, z);
}

fn write_str(out: &mut Vec<u8>, s: &str) -> Result<(), DimLinearError> {
    if s.len() > MAX_STRING_BYTES {
        return Err(DimLinearError::LimitExceeded("string"));
    }
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

fn write_style(out: &mut Vec<u8>, style: &AnnotationStyle) -> Result<(), DimLinearError> {
    write_str(out, &style.name)?;
    let mode_tag: u8 = match style.display_mode {
        DisplayMode::Decimal => 0,
        DisplayMode::Fractional => 1,
        DisplayMode::FeetInch => 2,
    };
    out.push(mode_tag);
    out.extend_from_slice(&style.precision.to_le_bytes());
    write_f64(out, style.text_height);
    write_f64(out, style.dim_scale);
    write_f64(out, style.arrow_size);
    write_f64(out, style.ext_offset);
    write_f64(out, style.ext_extension);
    write_str(out, &style.prefix)?;
    write_str(out, &style.suffix)?;
    Ok(())
}

fn write_dim_body(out: &mut Vec<u8>, dim: &LinearDimension) -> Result<(), DimLinearError> {
    write_point3(out, dim.plane.origin);
    write_point3(out, dim.plane.x_axis);
    write_point3(out, dim.plane.y_axis);
    write_point3(out, dim.plane.z_axis);
    write_point3(out, dim.origin_1);
    write_point3(out, dim.origin_2);
    write_point3(out, dim.dim_line_location);
    let orient_tag: u8 = match dim.orientation {
        DimOrientation::Horizontal => 0,
        DimOrientation::Vertical => 1,
    };
    out.push(orient_tag);
    write_f64(out, dim.measured_value);
    write_style(out, &dim.style)?;
    write_str(out, &dim.layer_name)?;
    Ok(())
}

struct ByteReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> ByteReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn is_empty(&self) -> bool {
        self.offset >= self.bytes.len()
    }

    fn take_exact(&mut self, len: usize) -> Result<&'a [u8], DimLinearError> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or(DimLinearError::CorruptRecord("offset overflow"))?;
        let slice = self
            .bytes
            .get(self.offset..end)
            .ok_or(DimLinearError::CorruptRecord("truncated record"))?;
        self.offset = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, DimLinearError> {
        let slice = self.take_exact(1)?;
        slice
            .first()
            .copied()
            .ok_or(DimLinearError::CorruptRecord("truncated u8"))
    }

    fn read_u32(&mut self) -> Result<u32, DimLinearError> {
        let slice = self.take_exact(4)?;
        let arr: [u8; 4] = slice
            .try_into()
            .map_err(|_| DimLinearError::CorruptRecord("truncated u32"))?;
        Ok(u32::from_le_bytes(arr))
    }

    fn read_i64(&mut self) -> Result<i64, DimLinearError> {
        let slice = self.take_exact(8)?;
        let arr: [u8; 8] = slice
            .try_into()
            .map_err(|_| DimLinearError::CorruptRecord("truncated i64"))?;
        Ok(i64::from_le_bytes(arr))
    }

    fn read_f64(&mut self) -> Result<f64, DimLinearError> {
        let slice = self.take_exact(8)?;
        let arr: [u8; 8] = slice
            .try_into()
            .map_err(|_| DimLinearError::CorruptRecord("truncated f64"))?;
        Ok(f64::from_bits(u64::from_le_bytes(arr)))
    }

    fn read_point3(&mut self) -> Result<[f64; 3], DimLinearError> {
        Ok([self.read_f64()?, self.read_f64()?, self.read_f64()?])
    }

    fn read_str(&mut self) -> Result<String, DimLinearError> {
        let len = self.read_u32()? as usize;
        if len > MAX_STRING_BYTES {
            return Err(DimLinearError::LimitExceeded("string"));
        }
        let slice = self.take_exact(len)?;
        std::str::from_utf8(slice)
            .map(str::to_owned)
            .map_err(|_| DimLinearError::CorruptRecord("invalid utf8"))
    }
}

fn read_style(cursor: &mut ByteReader<'_>) -> Result<AnnotationStyle, DimLinearError> {
    let name = cursor.read_str()?;
    let display_mode = match cursor.read_u8()? {
        0 => DisplayMode::Decimal,
        1 => DisplayMode::Fractional,
        2 => DisplayMode::FeetInch,
        _ => return Err(DimLinearError::CorruptRecord("unknown display mode")),
    };
    let precision = cursor.read_i64()?;
    let text_height = cursor.read_f64()?;
    let dim_scale = cursor.read_f64()?;
    let arrow_size = cursor.read_f64()?;
    let ext_offset = cursor.read_f64()?;
    let ext_extension = cursor.read_f64()?;
    let prefix = cursor.read_str()?;
    let suffix = cursor.read_str()?;
    Ok(AnnotationStyle {
        name,
        display_mode,
        precision,
        text_height,
        dim_scale,
        arrow_size,
        ext_offset,
        ext_extension,
        prefix,
        suffix,
    })
}

fn read_dim_body(cursor: &mut ByteReader<'_>) -> Result<LinearDimension, DimLinearError> {
    let origin = cursor.read_point3()?;
    let x_axis = cursor.read_point3()?;
    let y_axis = cursor.read_point3()?;
    let z_axis = cursor.read_point3()?;
    let plane = DimPlane {
        origin,
        x_axis,
        y_axis,
        z_axis,
    };
    plane.is_unit_orthonormal()?;
    let origin_1 = cursor.read_point3()?;
    let origin_2 = cursor.read_point3()?;
    let dim_line_location = cursor.read_point3()?;
    let orientation = match cursor.read_u8()? {
        0 => DimOrientation::Horizontal,
        1 => DimOrientation::Vertical,
        _ => return Err(DimLinearError::CorruptRecord("unknown orientation")),
    };
    let measured_value = cursor.read_f64()?;
    let style = read_style(cursor)?;
    let layer_name = cursor.read_str()?;
    Ok(LinearDimension {
        plane,
        origin_1,
        origin_2,
        dim_line_location,
        orientation,
        measured_value,
        style,
        layer_name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_PI_4;

    #[test]
    fn world_top_horizontal_and_vertical() {
        let style = AnnotationStyle::default_style();
        let horiz = compute_linear_dimension(
            &DimPlane::WORLD_TOP,
            [0.0, 0.0, 0.0],
            [30.0, 40.0, 0.0],
            [15.0, 60.0, 0.0],
            &style,
            "Default",
        )
        .expect("horizontal dim");
        assert_eq!(horiz.orientation, DimOrientation::Horizontal);
        assert_eq!(horiz.measured_value, 30.0);
        assert_eq!(horiz.formatted_text().expect("fmt"), "30.00");

        let vert = compute_linear_dimension(
            &DimPlane::WORLD_TOP,
            [0.0, 0.0, 0.0],
            [30.0, 40.0, 0.0],
            [50.0, 20.0, 0.0],
            &style,
            "Default",
        )
        .expect("vertical dim");
        assert_eq!(vert.orientation, DimOrientation::Vertical);
        assert_eq!(vert.measured_value, 40.0);
        assert_eq!(vert.formatted_text().expect("fmt"), "40.00");
    }

    #[test]
    fn rotated_cplane_45_measures_along_cplane_axes_without_rounding() {
        let plane = DimPlane::rotated_z([0.0, 0.0, 0.0], FRAC_PI_4).expect("45 deg plane");
        let loc_above = plane.unproject([3.5, 5.0, 0.0]).expect("loc");
        let style = AnnotationStyle::default_style();
        let dim = compute_linear_dimension(
            &plane,
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            loc_above,
            &style,
            "Default",
        )
        .expect("rotated dim");
        assert_eq!(dim.orientation, DimOrientation::Horizontal);
        let expected = 10.0 * FRAC_PI_4.dcos();
        let rel = (dim.measured_value - expected).abs() / expected;
        assert!(
            rel <= 1e-12,
            "measured={} expected={}",
            dim.measured_value,
            expected
        );
        assert_eq!(dim.formatted_text().expect("fmt"), "7.07");
    }

    #[test]
    fn exact_object_endpoints_and_mesh_refusal() {
        let (p1, p2) = extract_exact_endpoints(&ExactObjectSource::Line {
            start: [0.0, 0.0, 0.0],
            end: [12.5, 0.0, 0.0],
        })
        .expect("line endpoints");
        assert_eq!(p1, [0.0, 0.0, 0.0]);
        assert_eq!(p2, [12.5, 0.0, 0.0]);

        let err = extract_exact_endpoints(&ExactObjectSource::DisplayMeshProxy)
            .expect_err("mesh proxy must be refused");
        assert_eq!(err, DimLinearError::TessellationNotAllowed);
    }

    #[test]
    fn record_round_trip_preserves_exact_bits_and_style() {
        let plane = DimPlane::rotated_z([1.0, -2.0, 3.0], FRAC_PI_4).expect("plane");
        let mut style = AnnotationStyle::default_style();
        style.name = "Precision4".to_owned();
        style.precision = 4;
        style.prefix = "L=".to_owned();
        style.suffix = "mm".to_owned();

        let dim = compute_linear_dimension(
            &plane,
            [1.0, -2.0, 3.0],
            [11.0, -2.0, 3.0],
            plane.unproject([3.0, 8.0, 0.0]).expect("loc"),
            &style,
            "Annotations",
        )
        .expect("dim");

        let encoded = encode_record(&dim).expect("encode");
        let decoded = decode_record(&encoded).expect("decode");
        assert_eq!(decoded, dim);
        assert_eq!(
            decoded.measured_value.to_bits(),
            dim.measured_value.to_bits()
        );
        assert_eq!(decoded.formatted_text().expect("fmt"), "L=7.0711mm");
    }
}
