//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure aligned linear dimension computation, CPlane projection, annotation
//! style records, and display-text formatting via `unitformat`.
//!
//! Both 3D extension-line origins (`p1`, `p2`) and the dimension-line location
//! point (`loc`) are projected orthogonally onto the active construction plane
//! (`CPlaneFrame`) BEFORE measuring. The stored measurement is the exact
//! unrounded CPlane-projected segment length `hypot(u2 - u1, v2 - v1)`; display
//! rounding happens only when formatting text through [`crate::unitformat`].

use std::mem::size_of;
use std::ptr;

use crate::cplane::{cross, dot, frame_init, normalize};
use crate::python_norm::hypot2;
use crate::raw_span_is_valid;
use crate::unitformat::{format_checked, DisplayMode, UnitFormatError};

pub const DIM_ALIGNED_ABI_VERSION: u32 = 1;

pub const OK: i32 = 0;
pub const ERR_ABI: i32 = -1;
pub const ERR_NON_FINITE: i32 = -2;
pub const ERR_COINCIDENT: i32 = -3;
pub const ERR_DEGENERATE_FRAME: i32 = -4;
pub const ERR_FORMAT: i32 = -5;
pub const ERR_SHORT_BUFFER: i32 = 1;

pub const ZERO_TOLERANCE: f64 = 1.0e-12;
pub const ORTHO_TOLERANCE: f64 = 1.0e-6;
pub const MAX_STYLE_NAME_BYTES: usize = 1024;
pub const MAX_AFFIX_BYTES: usize = 1024;
pub const MAX_OVERRIDE_BYTES: usize = 16_384;
pub const MAX_STYLES: usize = 4096;

/// Typed errors returned by aligned-dimension calculation and style formatting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DimAlignedError {
    NonFinite,
    CoincidentPoints,
    DegenerateFrame,
    NonOrthogonalFrame,
    InvalidStyle(String),
    FormatError(UnitFormatError),
    StyleLimitExceeded,
    DuplicateStyle(String),
    StyleNotFound(String),
}

/// Construction plane frame in world coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CPlaneFrame {
    pub origin: [f64; 3],
    pub x_axis: [f64; 3],
    pub y_axis: [f64; 3],
    pub z_axis: [f64; 3],
}

impl CPlaneFrame {
    pub const WORLD_TOP: Self = Self {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };

    /// Return `true` when all coordinates are finite.
    pub fn is_finite(&self) -> bool {
        self.origin
            .iter()
            .chain(&self.x_axis)
            .chain(&self.y_axis)
            .chain(&self.z_axis)
            .all(|v| v.is_finite())
    }

    /// Validate and normalize this frame into a right-handed orthonormal basis,
    /// orthogonalizing `y_axis` against `x_axis` after the orthogonality check.
    pub fn validated(&self) -> Result<Self, DimAlignedError> {
        if !self.is_finite() {
            return Err(DimAlignedError::NonFinite);
        }
        let packed = frame_init(self.origin, self.x_axis, self.y_axis).map_err(|code| {
            if code == crate::cplane::ERR_NOT_PERPENDICULAR {
                DimAlignedError::NonOrthogonalFrame
            } else {
                DimAlignedError::DegenerateFrame
            }
        })?;
        let x = [packed[3], packed[4], packed[5]];
        let y_raw = [packed[6], packed[7], packed[8]];
        let xy = dot(x, y_raw).ok_or(DimAlignedError::NonFinite)?;
        let y = if xy == 0.0 {
            y_raw
        } else {
            let y_perp = [
                y_raw[0] - xy * x[0],
                y_raw[1] - xy * x[1],
                y_raw[2] - xy * x[2],
            ];
            normalize(y_perp).ok_or(DimAlignedError::DegenerateFrame)?
        };
        let z = cross(x, y).ok_or(DimAlignedError::DegenerateFrame)?;
        let z_in = normalize(self.z_axis).ok_or(DimAlignedError::DegenerateFrame)?;
        let align = dot(z_in, z).ok_or(DimAlignedError::NonFinite)?;
        if align < 1.0 - ORTHO_TOLERANCE {
            return Err(DimAlignedError::NonOrthogonalFrame);
        }
        Ok(Self {
            origin: self.origin,
            x_axis: x,
            y_axis: y,
            z_axis: z,
        })
    }

    /// Project a 3D world point orthogonally onto this CPlane, validating the
    /// frame first and returning `(u, v)` CPlane coordinates plus the projected
    /// 3D world point.
    pub fn project_point(&self, world: [f64; 3]) -> Result<([f64; 2], [f64; 3]), DimAlignedError> {
        let frame = self.validated()?;
        frame.project_point_validated(world)
    }

    fn project_point_validated(
        &self,
        world: [f64; 3],
    ) -> Result<([f64; 2], [f64; 3]), DimAlignedError> {
        if !finite3(world) {
            return Err(DimAlignedError::NonFinite);
        }
        let d = [
            world[0] - self.origin[0],
            world[1] - self.origin[1],
            world[2] - self.origin[2],
        ];
        let u = dot(d, self.x_axis).ok_or(DimAlignedError::NonFinite)?;
        let v = dot(d, self.y_axis).ok_or(DimAlignedError::NonFinite)?;
        let proj = self.to_world_2d(u, v)?;
        Ok(([u, v], proj))
    }

    /// Map CPlane-local `(u, v)` coordinates to a 3D world point on the CPlane.
    pub fn to_world_2d(&self, u: f64, v: f64) -> Result<[f64; 3], DimAlignedError> {
        if !u.is_finite() || !v.is_finite() {
            return Err(DimAlignedError::NonFinite);
        }
        let world = [
            self.origin[0] + self.x_axis[0] * u + self.y_axis[0] * v,
            self.origin[1] + self.x_axis[1] * u + self.y_axis[1] * v,
            self.origin[2] + self.x_axis[2] * u + self.y_axis[2] * v,
        ];
        if !finite3(world) {
            return Err(DimAlignedError::NonFinite);
        }
        Ok(world)
    }

    /// Map a CPlane-local direction `(du, dv)` to a unit/scaled world direction vector.
    pub fn vector_to_world_2d(&self, du: f64, dv: f64) -> Result<[f64; 3], DimAlignedError> {
        if !du.is_finite() || !dv.is_finite() {
            return Err(DimAlignedError::NonFinite);
        }
        let vec3 = [
            self.x_axis[0] * du + self.y_axis[0] * dv,
            self.x_axis[1] * du + self.y_axis[1] * dv,
            self.x_axis[2] * du + self.y_axis[2] * dv,
        ];
        if !finite3(vec3) {
            return Err(DimAlignedError::NonFinite);
        }
        Ok(vec3)
    }
}

/// Annotation dimension style controlling display formatting and spacing.
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotationStyle {
    pub name: String,
    pub display_mode: DisplayMode,
    pub precision: i64,
    pub text_height: f64,
    pub arrow_size: f64,
    pub extension_offset: f64,
    pub extension_overshoot: f64,
    pub baseline_spacing: f64,
    pub prefix: String,
    pub suffix: String,
}

impl Default for AnnotationStyle {
    fn default() -> Self {
        Self {
            name: "Default".to_owned(),
            display_mode: DisplayMode::Decimal,
            precision: 2,
            text_height: 1.0,
            arrow_size: 1.0,
            extension_offset: 0.5,
            extension_overshoot: 0.5,
            baseline_spacing: 3.0,
            prefix: String::new(),
            suffix: String::new(),
        }
    }
}

impl AnnotationStyle {
    /// Validate style names, positive sizing, and `unitformat` precision bounds.
    pub fn validate(&self) -> Result<(), DimAlignedError> {
        if self.name != self.name.trim() {
            return Err(DimAlignedError::InvalidStyle(
                "annotation style name must not have leading or trailing whitespace".to_owned(),
            ));
        }
        if self.name.is_empty() {
            return Err(DimAlignedError::InvalidStyle(
                "annotation style name must not be empty".to_owned(),
            ));
        }
        if self.name.len() > MAX_STYLE_NAME_BYTES {
            return Err(DimAlignedError::InvalidStyle(
                "annotation style name exceeds maximum length".to_owned(),
            ));
        }
        if self.prefix.len() > MAX_AFFIX_BYTES || self.suffix.len() > MAX_AFFIX_BYTES {
            return Err(DimAlignedError::InvalidStyle(
                "annotation style prefix or suffix exceeds maximum length".to_owned(),
            ));
        }
        for (label, value, strict_positive) in [
            ("text_height", self.text_height, true),
            ("baseline_spacing", self.baseline_spacing, true),
            ("arrow_size", self.arrow_size, false),
            ("extension_offset", self.extension_offset, false),
            ("extension_overshoot", self.extension_overshoot, false),
        ] {
            if !value.is_finite() {
                return Err(DimAlignedError::NonFinite);
            }
            if (strict_positive && value <= 0.0) || (!strict_positive && value < 0.0) {
                return Err(DimAlignedError::InvalidStyle(format!(
                    "annotation style {label} must be {}",
                    if strict_positive {
                        "positive"
                    } else {
                        "non-negative"
                    }
                )));
            }
        }
        format_checked(0.0, self.display_mode, self.precision)
            .map_err(DimAlignedError::FormatError)?;
        Ok(())
    }
}

/// Document-local table of annotation styles.
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotationStyleTable {
    styles: Vec<AnnotationStyle>,
    current_name: String,
}

impl Default for AnnotationStyleTable {
    fn default() -> Self {
        let default_style = AnnotationStyle::default();
        let current_name = default_style.name.clone();
        Self {
            styles: vec![default_style],
            current_name,
        }
    }
}

impl AnnotationStyleTable {
    /// Create a table seeded with a validated initial style.
    pub fn with_default(style: AnnotationStyle) -> Result<Self, DimAlignedError> {
        style.validate()?;
        let current_name = style.name.clone();
        Ok(Self {
            styles: vec![style],
            current_name,
        })
    }

    /// Return all registered styles in table order.
    pub fn styles(&self) -> &[AnnotationStyle] {
        &self.styles
    }

    /// Return the active style name.
    pub fn current_name(&self) -> &str {
        &self.current_name
    }

    /// Look up a style by name (ASCII case-insensitive).
    pub fn get(&self, name: &str) -> Option<&AnnotationStyle> {
        let needle = name.trim();
        self.styles
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(needle))
    }

    /// Return the currently selected annotation style.
    pub fn current(&self) -> Option<&AnnotationStyle> {
        self.get(&self.current_name)
    }

    /// Set the active style by name.
    pub fn set_current(&mut self, name: &str) -> Result<&AnnotationStyle, DimAlignedError> {
        let needle = name.trim();
        let idx = self
            .styles
            .iter()
            .position(|s| s.name.eq_ignore_ascii_case(needle))
            .ok_or_else(|| DimAlignedError::StyleNotFound(needle.to_owned()))?;
        self.current_name = self.styles[idx].name.clone();
        Ok(&self.styles[idx])
    }

    /// Insert a new style, rejecting duplicate names (case-insensitively).
    pub fn insert(&mut self, style: AnnotationStyle) -> Result<(), DimAlignedError> {
        style.validate()?;
        if self.styles.len() >= MAX_STYLES {
            return Err(DimAlignedError::StyleLimitExceeded);
        }
        if self.get(&style.name).is_some() {
            return Err(DimAlignedError::DuplicateStyle(style.name));
        }
        self.styles.push(style);
        Ok(())
    }

    /// Insert or replace a style with the same name (case-insensitively).
    pub fn upsert(&mut self, style: AnnotationStyle) -> Result<(), DimAlignedError> {
        style.validate()?;
        if let Some(existing) = self
            .styles
            .iter_mut()
            .find(|s| s.name.eq_ignore_ascii_case(&style.name))
        {
            if self.current_name.eq_ignore_ascii_case(&existing.name) {
                self.current_name = style.name.clone();
            }
            *existing = style;
            return Ok(());
        }
        if self.styles.len() >= MAX_STYLES {
            return Err(DimAlignedError::StyleLimitExceeded);
        }
        self.styles.push(style);
        Ok(())
    }
}

/// Exact CPlane-projected geometry of one aligned linear dimension.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DimAlignedGeometry {
    pub ext1_origin: [f64; 3],
    pub ext2_origin: [f64; 3],
    pub dim_line_start: [f64; 3],
    pub dim_line_end: [f64; 3],
    pub text_position: [f64; 3],
    pub uv1: [f64; 2],
    pub uv2: [f64; 2],
    pub direction: [f64; 3],
    pub in_plane_normal: [f64; 3],
    pub signed_offset: f64,
    pub measurement: f64,
}

/// Complete immutable annotation object record for one aligned linear dimension.
#[derive(Clone, Debug, PartialEq)]
pub struct DimAlignedRecord {
    pub geometry: DimAlignedGeometry,
    pub style_name: String,
    pub formatted_text: String,
    pub text_override: Option<String>,
}

/// Compute an aligned linear dimension by projecting `p1`, `p2`, and
/// `dim_line_location` into `frame` before measuring.
pub fn compute_aligned_dimension(
    frame: CPlaneFrame,
    p1: [f64; 3],
    p2: [f64; 3],
    dim_line_location: [f64; 3],
) -> Result<DimAlignedGeometry, DimAlignedError> {
    let frame = frame.validated()?;
    let (uv1, ext1_origin) = frame.project_point_validated(p1)?;
    let (uv2, ext2_origin) = frame.project_point_validated(p2)?;
    let (loc_uv, _) = frame.project_point_validated(dim_line_location)?;

    let du = uv2[0] - uv1[0];
    let dv = uv2[1] - uv1[1];
    if !du.is_finite() || !dv.is_finite() {
        return Err(DimAlignedError::NonFinite);
    }
    let measurement = hypot2(du, dv);
    if !measurement.is_finite() {
        return Err(DimAlignedError::NonFinite);
    }
    if measurement <= ZERO_TOLERANCE {
        return Err(DimAlignedError::CoincidentPoints);
    }

    let dir_u = du / measurement;
    let dir_v = dv / measurement;
    let perp_u = -dir_v;
    let perp_v = dir_u;
    let signed_offset = (loc_uv[0] - uv1[0]) * perp_u + (loc_uv[1] - uv1[1]) * perp_v;
    if !signed_offset.is_finite() {
        return Err(DimAlignedError::NonFinite);
    }

    build_geometry_from_uv(
        frame,
        ext1_origin,
        ext2_origin,
        uv1,
        uv2,
        dir_u,
        dir_v,
        perp_u,
        perp_v,
        signed_offset,
        measurement,
    )
}

/// Compute an aligned linear dimension at a given `signed_offset` along the
/// CPlane-projected segment's left-hand normal (used by Continue/Baseline chaining).
pub fn compute_offset_aligned_dimension(
    frame: CPlaneFrame,
    p1: [f64; 3],
    p2: [f64; 3],
    signed_offset: f64,
) -> Result<DimAlignedGeometry, DimAlignedError> {
    if !signed_offset.is_finite() {
        return Err(DimAlignedError::NonFinite);
    }
    let frame = frame.validated()?;
    let (uv1, ext1_origin) = frame.project_point_validated(p1)?;
    let (uv2, ext2_origin) = frame.project_point_validated(p2)?;

    let du = uv2[0] - uv1[0];
    let dv = uv2[1] - uv1[1];
    if !du.is_finite() || !dv.is_finite() {
        return Err(DimAlignedError::NonFinite);
    }
    let measurement = hypot2(du, dv);
    if !measurement.is_finite() {
        return Err(DimAlignedError::NonFinite);
    }
    if measurement <= ZERO_TOLERANCE {
        return Err(DimAlignedError::CoincidentPoints);
    }

    let dir_u = du / measurement;
    let dir_v = dv / measurement;
    let perp_u = -dir_v;
    let perp_v = dir_u;

    build_geometry_from_uv(
        frame,
        ext1_origin,
        ext2_origin,
        uv1,
        uv2,
        dir_u,
        dir_v,
        perp_u,
        perp_v,
        signed_offset,
        measurement,
    )
}

#[inline]
fn midpoint_scalar(a: f64, b: f64) -> f64 {
    if (a >= 0.0) == (b >= 0.0) {
        a + 0.5 * (b - a)
    } else {
        0.5 * a + 0.5 * b
    }
}

#[allow(clippy::too_many_arguments)]
fn build_geometry_from_uv(
    frame: CPlaneFrame,
    ext1_origin: [f64; 3],
    ext2_origin: [f64; 3],
    uv1: [f64; 2],
    uv2: [f64; 2],
    dir_u: f64,
    dir_v: f64,
    perp_u: f64,
    perp_v: f64,
    signed_offset: f64,
    measurement: f64,
) -> Result<DimAlignedGeometry, DimAlignedError> {
    let off_u = signed_offset * perp_u;
    let off_v = signed_offset * perp_v;
    let dim_u1 = uv1[0] + off_u;
    let dim_v1 = uv1[1] + off_v;
    let dim_u2 = uv2[0] + off_u;
    let dim_v2 = uv2[1] + off_v;
    let mid_u = midpoint_scalar(dim_u1, dim_u2);
    let mid_v = midpoint_scalar(dim_v1, dim_v2);

    let dim_line_start = frame.to_world_2d(dim_u1, dim_v1)?;
    let dim_line_end = frame.to_world_2d(dim_u2, dim_v2)?;
    let text_position = frame.to_world_2d(mid_u, mid_v)?;
    let direction = frame.vector_to_world_2d(dir_u, dir_v)?;
    let in_plane_normal = frame.vector_to_world_2d(perp_u, perp_v)?;

    Ok(DimAlignedGeometry {
        ext1_origin,
        ext2_origin,
        dim_line_start,
        dim_line_end,
        text_position,
        uv1,
        uv2,
        direction,
        in_plane_normal,
        signed_offset,
        measurement,
    })
}

/// Format an exact aligned measurement for display using `style` and [`crate::unitformat`].
/// Rounding is performed strictly at format time; `measurement` is never mutated.
pub fn format_dimension_text(
    measurement: f64,
    style: &AnnotationStyle,
    text_override: Option<&str>,
) -> Result<String, DimAlignedError> {
    if !measurement.is_finite() {
        return Err(DimAlignedError::NonFinite);
    }
    style.validate()?;
    if let Some(override_text) = text_override {
        if override_text.len() > MAX_OVERRIDE_BYTES {
            return Err(DimAlignedError::InvalidStyle(
                "dimension text override exceeds maximum length".to_owned(),
            ));
        }
        return Ok(override_text.to_owned());
    }
    let formatted = format_checked(measurement, style.display_mode, style.precision)
        .map_err(DimAlignedError::FormatError)?;
    Ok(format!("{}{}{}", style.prefix, formatted, style.suffix))
}

/// Build a complete [`DimAlignedRecord`] from CPlane-projected geometry and style.
pub fn build_dimension_record(
    geometry: DimAlignedGeometry,
    style: &AnnotationStyle,
    text_override: Option<&str>,
) -> Result<DimAlignedRecord, DimAlignedError> {
    let formatted_text = format_dimension_text(geometry.measurement, style, text_override)?;
    Ok(DimAlignedRecord {
        geometry,
        style_name: style.name.clone(),
        formatted_text,
        text_override: text_override.map(str::to_owned),
    })
}

#[inline]
fn finite3(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

// ---------------------------------------------------------------------------
// C ABI exports
// ---------------------------------------------------------------------------

#[inline]
fn spans_overlap<T, U>(a: *const T, a_len: usize, b: *const U, b_len: usize) -> bool {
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

#[inline]
unsafe fn read_f64_array<const N: usize>(ptr: *const f64) -> Option<[f64; N]> {
    if !raw_span_is_valid(ptr, N) {
        return None;
    }
    let mut buf = [0.0f64; N];
    unsafe { ptr::copy_nonoverlapping(ptr, buf.as_mut_ptr(), N) };
    buf.iter().all(|c| c.is_finite()).then_some(buf)
}

/// Return the stable ABI version for the aligned-dimension exports (`1`).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_dim_aligned_abi_version() -> u32 {
    DIM_ALIGNED_ABI_VERSION
}

/// Compute an aligned linear dimension in the CPlane `frame9` (`origin`, `x_axis`, `y_axis`).
///
/// Writes:
/// - `*out_measurement`: exact CPlane-projected length
/// - `out_dim_line6`: `[start_x, start_y, start_z, end_x, end_y, end_z]`
/// - `out_text_pos3`: `[text_x, text_y, text_z]`
///
/// Fails closed without writing to any output buffer on malformed ABI pointers,
/// overlaps, non-finite inputs, degenerate frames, or coincident projected points.
///
/// # Safety
/// `frame9` must reference 9 readable `f64` values; `p1`, `p2`, `loc` 3 each;
/// `out_measurement` 1 writable `f64`; `out_dim_line6` 6 writable `f64`s;
/// `out_text_pos3` 3 writable `f64`s. All output spans must be mutually disjoint
/// and disjoint from all input spans (read-only input spans may alias).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_dim_aligned_compute_v1(
    frame9: *const f64,
    p1: *const f64,
    p2: *const f64,
    loc: *const f64,
    out_measurement: *mut f64,
    out_dim_line6: *mut f64,
    out_text_pos3: *mut f64,
) -> i32 {
    let inputs = [(frame9, 9usize), (p1, 3usize), (p2, 3usize), (loc, 3usize)];
    let outputs = [
        (out_measurement, 1usize),
        (out_dim_line6, 6usize),
        (out_text_pos3, 3usize),
    ];
    for &(in_ptr, in_len) in &inputs {
        if !raw_span_is_valid(in_ptr, in_len) {
            return ERR_ABI;
        }
    }
    for &(out_ptr, out_len) in &outputs {
        if out_ptr.is_null() || !raw_span_is_valid(out_ptr.cast_const(), out_len) {
            return ERR_ABI;
        }
        for &(in_ptr, in_len) in &inputs {
            if spans_overlap(in_ptr, in_len, out_ptr.cast_const(), out_len) {
                return ERR_ABI;
            }
        }
    }
    if spans_overlap(
        out_measurement.cast_const(),
        1,
        out_dim_line6.cast_const(),
        6,
    ) || spans_overlap(
        out_measurement.cast_const(),
        1,
        out_text_pos3.cast_const(),
        3,
    ) || spans_overlap(out_dim_line6.cast_const(), 6, out_text_pos3.cast_const(), 3)
    {
        return ERR_ABI;
    }

    let (Some(f9), Some(wp1), Some(wp2), Some(wloc)) = (
        unsafe { read_f64_array::<9>(frame9) },
        unsafe { read_f64_array::<3>(p1) },
        unsafe { read_f64_array::<3>(p2) },
        unsafe { read_f64_array::<3>(loc) },
    ) else {
        return ERR_NON_FINITE;
    };

    let Ok(packed) = frame_init(
        [f9[0], f9[1], f9[2]],
        [f9[3], f9[4], f9[5]],
        [f9[6], f9[7], f9[8]],
    ) else {
        return ERR_DEGENERATE_FRAME;
    };
    let x = [packed[3], packed[4], packed[5]];
    let y = [packed[6], packed[7], packed[8]];
    let Some(z) = cross(x, y) else {
        return ERR_DEGENERATE_FRAME;
    };
    let frame = CPlaneFrame {
        origin: [packed[0], packed[1], packed[2]],
        x_axis: x,
        y_axis: y,
        z_axis: z,
    };

    let geom = match compute_aligned_dimension(frame, wp1, wp2, wloc) {
        Ok(g) => g,
        Err(DimAlignedError::NonFinite) => return ERR_NON_FINITE,
        Err(DimAlignedError::CoincidentPoints) => return ERR_COINCIDENT,
        Err(DimAlignedError::DegenerateFrame | DimAlignedError::NonOrthogonalFrame) => {
            return ERR_DEGENERATE_FRAME;
        }
        Err(_) => return ERR_ABI,
    };

    let line6 = [
        geom.dim_line_start[0],
        geom.dim_line_start[1],
        geom.dim_line_start[2],
        geom.dim_line_end[0],
        geom.dim_line_end[1],
        geom.dim_line_end[2],
    ];
    unsafe {
        ptr::write(out_measurement, geom.measurement);
        ptr::copy_nonoverlapping(line6.as_ptr(), out_dim_line6, 6);
        ptr::copy_nonoverlapping(geom.text_position.as_ptr(), out_text_pos3, 3);
    }
    OK
}

/// Format an exact aligned-dimension measurement via `unitformat` into `out`.
///
/// `mode`: `0` = Decimal, `1` = Fractional, `2` = FeetInch.
/// Returns `OK` (`0`), `ERR_SHORT_BUFFER` (`1`, writing required size to `needed[0]`),
/// or a negative error code without writing `out`.
///
/// # Safety
/// `needed` must point to 1 writable `usize`; when `out_cap > 0`, `out` must
/// point to `out_cap` writable `u8` slots disjoint from `needed`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_dim_aligned_format_v1(
    measurement: f64,
    mode: u32,
    precision: i64,
    out: *mut u8,
    out_cap: usize,
    needed: *mut usize,
) -> i32 {
    if needed.is_null()
        || !raw_span_is_valid(needed.cast_const(), 1)
        || !raw_span_is_valid(out.cast_const(), out_cap)
        || spans_overlap(out.cast_const(), out_cap, needed.cast_const(), 1)
    {
        return ERR_ABI;
    }
    let display_mode = match mode {
        0 => DisplayMode::Decimal,
        1 => DisplayMode::Fractional,
        2 => DisplayMode::FeetInch,
        _ => return ERR_ABI,
    };
    let style = AnnotationStyle {
        display_mode,
        precision,
        ..AnnotationStyle::default()
    };
    let Ok(text) = format_dimension_text(measurement, &style, None) else {
        return ERR_FORMAT;
    };
    let bytes = text.as_bytes();
    unsafe { ptr::write(needed, bytes.len()) };
    if out_cap < bytes.len() {
        return ERR_SHORT_BUFFER;
    }
    if !bytes.is_empty() {
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    #[test]
    fn three_four_five_on_xy_cplane_gives_exact_five() {
        let geom = compute_aligned_dimension(
            CPlaneFrame::WORLD_TOP,
            [0.0, 0.0, 0.0],
            [3.0, 4.0, 0.0],
            [1.5, 2.0 + 3.0, 0.0],
        )
        .expect("valid dimension");
        assert!((geom.measurement - 5.0).abs() <= 1e-12);
        let style = AnnotationStyle::default();
        assert_eq!(
            format_dimension_text(geom.measurement, &style, None).expect("format"),
            "5.00"
        );
    }

    #[test]
    fn off_cplane_point_z_seven_projects_before_measuring() {
        let geom = compute_aligned_dimension(
            CPlaneFrame::WORLD_TOP,
            [0.0, 0.0, 0.0],
            [3.0, 4.0, 7.0],
            [0.0, 5.0, 11.0],
        )
        .expect("projected dimension");
        assert!((geom.measurement - 5.0).abs() <= 1e-12);
        assert_eq!(geom.ext1_origin[2], 0.0);
        assert_eq!(geom.ext2_origin[2], 0.0);
        assert_eq!(geom.dim_line_start[2], 0.0);
        assert_eq!(geom.dim_line_end[2], 0.0);
    }

    #[test]
    fn abi_rejects_overlap_and_short_buffer_safely() {
        assert_eq!(narwhal_pure_core_dim_aligned_abi_version(), 1);
        let frame9 = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let p1 = [0.0, 0.0, 0.0];
        let p2 = [3.0, 4.0, 7.0];
        let loc = [0.0, 5.0, 0.0];
        let mut meas = MaybeUninit::<f64>::uninit();
        let mut line6 = [MaybeUninit::<f64>::uninit(); 6];
        let mut text3 = [MaybeUninit::<f64>::uninit(); 3];
        let rc = unsafe {
            narwhal_pure_core_dim_aligned_compute_v1(
                frame9.as_ptr(),
                p1.as_ptr(),
                p2.as_ptr(),
                loc.as_ptr(),
                meas.as_mut_ptr(),
                line6.as_mut_ptr().cast::<f64>(),
                text3.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc, OK);
        assert!((unsafe { meas.assume_init() } - 5.0).abs() <= 1e-12);

        // Short format buffer leaves buffer untouched.
        let mut small = [0xAAu8; 2];
        let mut needed = 0usize;
        let frc = unsafe {
            narwhal_pure_core_dim_aligned_format_v1(
                5.0,
                0,
                2,
                small.as_mut_ptr(),
                small.len(),
                &mut needed,
            )
        };
        assert_eq!(frc, ERR_SHORT_BUFFER);
        assert_eq!(needed, 4);
        assert_eq!(small, [0xAAu8; 2]);
    }
}
