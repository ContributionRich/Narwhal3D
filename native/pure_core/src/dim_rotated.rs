//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure construction-plane (CPlane) rotated linear dimension math and formatting
//! for `DimRotated` (Issue #961).
//!
//! Computes exact unrounded linear measurements `|(p2_cplane - p1_cplane) · d|`
//! along a direction specified either by a CPlane rotation angle in degrees or
//! by two picked 3D points projected onto the CPlane, and delegates text
//! formatting to [`crate::unitformat`] so rounding happens only at format time.
//! Supports `Continue` and `Baseline` chaining along the fixed rotation direction
//! and rejects display-mesh proxies in favor of exact geometry endpoints.

use crate::cplane::{cross, frame_init, frame_vector_to_world, normalize};
use crate::detmath::DetMath;
use crate::unitformat::{format_checked, DisplayMode, UnitFormatError};

/// Minimum 2D CPlane length for a two-point direction vector.
const DIR_NORM_EPS: f64 = 1.0e-12;
/// Maximum UTF-8 bytes allowed in style name, prefix, or suffix fields.
pub const MAX_STYLE_TEXT_BYTES: usize = 1024;

/// A 3D point or vector in model units.
pub type Point3 = [f64; 3];

/// Construction plane defined by origin and right-handed X/Y axes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CPlane {
    pub origin: Point3,
    pub xaxis: Point3,
    pub yaxis: Point3,
}

impl CPlane {
    /// World XY construction plane at the origin.
    pub const WORLD_TOP: Self = Self {
        origin: [0.0, 0.0, 0.0],
        xaxis: [1.0, 0.0, 0.0],
        yaxis: [0.0, 1.0, 0.0],
    };

    /// Validate and normalize `(origin, xaxis, yaxis)` into a right-handed orthonormal CPlane.
    pub fn new(origin: Point3, xaxis: Point3, yaxis: Point3) -> Result<Self, DimRotatedError> {
        let raw = Self {
            origin,
            xaxis,
            yaxis,
        };
        let frame = raw.validated_frame_array()?;
        Ok(Self {
            origin: [frame[0], frame[1], frame[2]],
            xaxis: [frame[3], frame[4], frame[5]],
            yaxis: [frame[6], frame[7], frame[8]],
        })
    }

    /// Return the validated, Gram-Schmidt orthonormalized 9-double CPlane frame array.
    pub fn validated_frame_array(&self) -> Result<[f64; 9], DimRotatedError> {
        let frame = frame_init(self.origin, self.xaxis, self.yaxis)
            .map_err(|_| DimRotatedError::InvalidCPlane)?;
        let x = [frame[3], frame[4], frame[5]];
        let y_raw = [frame[6], frame[7], frame[8]];
        let xy = x[0] * y_raw[0] + x[1] * y_raw[1] + x[2] * y_raw[2];
        let y_ortho = [
            y_raw[0] - xy * x[0],
            y_raw[1] - xy * x[1],
            y_raw[2] - xy * x[2],
        ];
        let y = normalize(y_ortho).ok_or(DimRotatedError::InvalidCPlane)?;
        Ok([
            frame[0], frame[1], frame[2], x[0], x[1], x[2], y[0], y[1], y[2],
        ])
    }

    /// Right-handed unit Z normal of the CPlane.
    pub fn zaxis(&self) -> Result<Point3, DimRotatedError> {
        let frame = self.validated_frame_array()?;
        let x = [frame[3], frame[4], frame[5]];
        let y = [frame[6], frame[7], frame[8]];
        cross(x, y)
            .and_then(normalize)
            .ok_or(DimRotatedError::InvalidCPlane)
    }
}

/// Exactness provenance of an edge or curve selected with `Object`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExactGeometryKind {
    ExactLine,
    ExactCurve,
    ExactBrepEdge,
    DisplayMeshProxy,
}

/// Endpoints extracted from a selected curve or master B-Rep edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExactEdgeEndpoints {
    pub start: Point3,
    pub end: Point3,
    pub kind: ExactGeometryKind,
}

/// Validate that selected object endpoints come from exact geometry, never a display proxy mesh.
pub fn validate_exact_edge_endpoints(
    edge: ExactEdgeEndpoints,
) -> Result<(Point3, Point3), DimRotatedError> {
    if edge.kind == ExactGeometryKind::DisplayMeshProxy {
        return Err(DimRotatedError::DisplayMeshProxyRefused);
    }
    if !is_finite3(edge.start) || !is_finite3(edge.end) {
        return Err(DimRotatedError::NonFinite);
    }
    Ok((edge.start, edge.end))
}

/// User specification of the measurement direction in the CPlane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DirectionInput {
    /// Rotation angle in degrees counter-clockwise from CPlane +X toward +Y.
    AngleDeg(f64),
    /// Two picked 3D points whose projection onto the CPlane defines the direction.
    TwoPoints { start: Point3, end: Point3 },
}

/// Resolved unit direction in CPlane 2D and world 3D coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedDirection {
    /// Angle in degrees counter-clockwise from CPlane +X (`0` = +X, `90` = +Y).
    pub angle_deg: f64,
    /// Unit 2D direction vector `(du, dv)` in the CPlane.
    pub dir_cplane: [f64; 2],
    /// Unit 2D extension-line normal `(-dv, du)` in the CPlane.
    pub normal_cplane: [f64; 2],
    /// Unit 3D direction vector in world coordinates.
    pub dir_world: Point3,
}

impl ResolvedDirection {
    /// True when every stored coordinate and angle is finite, unit-length,
    /// and `normal_cplane` is perpendicular to `dir_cplane` in the CPlane.
    pub fn is_valid(&self) -> bool {
        self.angle_deg.is_finite()
            && self.dir_cplane.iter().all(|v| v.is_finite())
            && self.normal_cplane.iter().all(|v| v.is_finite())
            && is_finite3(self.dir_world)
            && (self.dir_cplane[0].dhypot(self.dir_cplane[1]) - 1.0).abs() <= 1.0e-6
            && (self.normal_cplane[0] + self.dir_cplane[1]).abs() <= 1.0e-9
            && (self.normal_cplane[1] - self.dir_cplane[0]).abs() <= 1.0e-9
    }

    /// True when this direction is valid and its world vector matches `cplane`.
    pub fn is_consistent_with_cplane(&self, cplane: &CPlane) -> bool {
        if !self.is_valid() {
            return false;
        }
        let Ok(frame) = cplane.validated_frame_array() else {
            return false;
        };
        let Some(expected_world) =
            frame_vector_to_world(&frame, [self.dir_cplane[0], self.dir_cplane[1], 0.0])
        else {
            return false;
        };
        (0..3).all(|i| (self.dir_world[i] - expected_world[i]).abs() <= 1.0e-9)
    }
}

/// Style governing dimension formatting and layout parameters.
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotationStyle {
    pub name: String,
    pub display_mode: DisplayMode,
    pub precision: i64,
    pub text_height: f64,
    pub arrow_size: f64,
    pub extension_line_offset: f64,
    pub extension_line_extension: f64,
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
            text_height: 2.5,
            arrow_size: 2.5,
            extension_line_offset: 0.5,
            extension_line_extension: 1.0,
            baseline_spacing: 8.0,
            prefix: String::new(),
            suffix: String::new(),
        }
    }
}

impl AnnotationStyle {
    /// Validate style numeric invariants and display formatting compatibility.
    pub fn validate(&self) -> Result<(), DimRotatedError> {
        if self.name.len() > MAX_STYLE_TEXT_BYTES
            || self.prefix.len() > MAX_STYLE_TEXT_BYTES
            || self.suffix.len() > MAX_STYLE_TEXT_BYTES
        {
            return Err(DimRotatedError::InvalidAnnotationStyle);
        }
        if !self.text_height.is_finite()
            || self.text_height <= 0.0
            || !self.arrow_size.is_finite()
            || self.arrow_size < 0.0
            || !self.extension_line_offset.is_finite()
            || self.extension_line_offset < 0.0
            || !self.extension_line_extension.is_finite()
            || self.extension_line_extension < 0.0
            || !self.baseline_spacing.is_finite()
            || self.baseline_spacing <= 0.0
        {
            return Err(DimRotatedError::InvalidAnnotationStyle);
        }
        format_checked(0.0, self.display_mode, self.precision)
            .map_err(|_| DimRotatedError::InvalidAnnotationStyle)?;
        Ok(())
    }
}

/// Complete exact measurement and CPlane placement result for one rotated linear dimension.
#[derive(Clone, Debug, PartialEq)]
pub struct DimRotatedMeasurement {
    /// Exact unrounded linear measurement `|(p2_cplane - p1_cplane) · dir_cplane|`.
    pub value: f64,
    /// Signed projection `(p2_cplane - p1_cplane) · dir_cplane`.
    pub signed_projection: f64,
    /// Resolved direction along which the measurement was taken.
    pub direction: ResolvedDirection,
    /// First origin projected into the CPlane (`w = 0`), in world coordinates.
    pub p1_cplane_world: Point3,
    /// Second origin projected into the CPlane (`w = 0`), in world coordinates.
    pub p2_cplane_world: Point3,
    /// Dimension-line endpoint corresponding to `p1`, in world coordinates.
    pub dim_line_start: Point3,
    /// Dimension-line endpoint corresponding to `p2`, in world coordinates.
    pub dim_line_end: Point3,
    /// Dimension text anchor midpoint on the dimension line, in world coordinates.
    pub text_position: Point3,
    /// Display text formatted through [`crate::unitformat`] at format time only.
    pub formatted_text: String,
}

/// Errors returned by [`resolve_direction`] and dimension computation functions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DimRotatedError {
    NonFinite,
    InvalidCPlane,
    DegenerateDirection,
    InvalidAnnotationStyle,
    DisplayMeshProxyRefused,
    FormatError(UnitFormatError),
}

#[inline]
fn is_finite3(p: Point3) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[2].is_finite()
}

/// Resolve a typed degree angle or two 3D points into a unit direction in `cplane`.
pub fn resolve_direction(
    cplane: &CPlane,
    input: DirectionInput,
) -> Result<ResolvedDirection, DimRotatedError> {
    let frame = cplane.validated_frame_array()?;
    match input {
        DirectionInput::AngleDeg(angle_deg) => {
            if !angle_deg.is_finite() {
                return Err(DimRotatedError::NonFinite);
            }
            let angle_rad = angle_deg.to_radians();
            let (sin_a, cos_a) = angle_rad.dsin_cos();
            if !sin_a.is_finite() || !cos_a.is_finite() {
                return Err(DimRotatedError::NonFinite);
            }
            let dir_cplane = [cos_a, sin_a];
            let normal_cplane = [-sin_a, cos_a];
            let dir_world = frame_vector_to_world(&frame, [cos_a, sin_a, 0.0])
                .ok_or(DimRotatedError::NonFinite)?;
            Ok(ResolvedDirection {
                angle_deg,
                dir_cplane,
                normal_cplane,
                dir_world,
            })
        }
        DirectionInput::TwoPoints { start, end } => {
            if !is_finite3(start) || !is_finite3(end) {
                return Err(DimRotatedError::NonFinite);
            }
            let delta_world = [end[0] - start[0], end[1] - start[1], end[2] - start[2]];
            if !is_finite3(delta_world) {
                return Err(DimRotatedError::NonFinite);
            }
            let x_axis = [frame[3], frame[4], frame[5]];
            let y_axis = [frame[6], frame[7], frame[8]];
            let du = delta_world[0] * x_axis[0]
                + delta_world[1] * x_axis[1]
                + delta_world[2] * x_axis[2];
            let dv = delta_world[0] * y_axis[0]
                + delta_world[1] * y_axis[1]
                + delta_world[2] * y_axis[2];
            let len = du.dhypot(dv);
            if !len.is_finite() || len < DIR_NORM_EPS {
                return Err(DimRotatedError::DegenerateDirection);
            }
            let u_hat = du / len;
            let v_hat = dv / len;
            if !u_hat.is_finite() || !v_hat.is_finite() {
                return Err(DimRotatedError::NonFinite);
            }
            let angle_deg = v_hat.datan2(u_hat).to_degrees();
            if !angle_deg.is_finite() {
                return Err(DimRotatedError::NonFinite);
            }
            let dir_cplane = [u_hat, v_hat];
            let normal_cplane = [-v_hat, u_hat];
            let dir_world = frame_vector_to_world(&frame, [u_hat, v_hat, 0.0])
                .ok_or(DimRotatedError::NonFinite)?;
            Ok(ResolvedDirection {
                angle_deg,
                dir_cplane,
                normal_cplane,
                dir_world,
            })
        }
    }
}

/// Format an unrounded measurement value according to `style` using [`crate::unitformat`].
pub fn format_dimension_text(
    value: f64,
    style: &AnnotationStyle,
) -> Result<String, DimRotatedError> {
    style.validate()?;
    if !value.is_finite() {
        return Err(DimRotatedError::NonFinite);
    }
    let body = format_checked(value, style.display_mode, style.precision)
        .map_err(DimRotatedError::FormatError)?;
    Ok(format!("{}{body}{}", style.prefix, style.suffix))
}

/// Compute a rotated linear dimension from a [`DirectionInput`], two 3D origin points,
/// and a dimension-line location point in `cplane`.
pub fn compute_dim_rotated(
    cplane: &CPlane,
    direction: DirectionInput,
    p1: Point3,
    p2: Point3,
    dim_line_loc: Point3,
    style: &AnnotationStyle,
) -> Result<DimRotatedMeasurement, DimRotatedError> {
    let resolved = resolve_direction(cplane, direction)?;
    compute_dim_rotated_with_resolved(cplane, resolved, p1, p2, dim_line_loc, style)
}

/// Compute a rotated linear dimension from an already-resolved CPlane direction.
pub fn compute_dim_rotated_with_resolved(
    cplane: &CPlane,
    direction: ResolvedDirection,
    p1: Point3,
    p2: Point3,
    dim_line_loc: Point3,
    style: &AnnotationStyle,
) -> Result<DimRotatedMeasurement, DimRotatedError> {
    let frame = cplane.validated_frame_array()?;
    if !direction.is_consistent_with_cplane(cplane) {
        return Err(DimRotatedError::DegenerateDirection);
    }
    if !is_finite3(p1) || !is_finite3(p2) || !is_finite3(dim_line_loc) {
        return Err(DimRotatedError::NonFinite);
    }
    style.validate()?;

    let origin = [frame[0], frame[1], frame[2]];
    let x_axis = [frame[3], frame[4], frame[5]];
    let y_axis = [frame[6], frame[7], frame[8]];
    let z_axis = cross(x_axis, y_axis).ok_or(DimRotatedError::InvalidCPlane)?;

    let d = direction.dir_cplane;
    let n = direction.normal_cplane;

    // Project differences before subtracting CPlane origin to avoid catastrophic cancellation
    // when the CPlane origin is far from the picked points.
    let delta_p = [p2[0] - p1[0], p2[1] - p1[1], p2[2] - p1[2]];
    let delta_loc = [
        dim_line_loc[0] - p1[0],
        dim_line_loc[1] - p1[1],
        dim_line_loc[2] - p1[2],
    ];
    if !is_finite3(delta_p) || !is_finite3(delta_loc) {
        return Err(DimRotatedError::NonFinite);
    }

    let du = delta_p[0] * x_axis[0] + delta_p[1] * x_axis[1] + delta_p[2] * x_axis[2];
    let dv = delta_p[0] * y_axis[0] + delta_p[1] * y_axis[1] + delta_p[2] * y_axis[2];
    let signed_projection = du * d[0] + dv * d[1];
    if !signed_projection.is_finite() {
        return Err(DimRotatedError::NonFinite);
    }
    let value = signed_projection.abs();

    let p1_from_origin = [p1[0] - origin[0], p1[1] - origin[1], p1[2] - origin[2]];
    let p1_w = p1_from_origin[0] * z_axis[0]
        + p1_from_origin[1] * z_axis[1]
        + p1_from_origin[2] * z_axis[2];
    let p1_cplane_world = [
        p1[0] - p1_w * z_axis[0],
        p1[1] - p1_w * z_axis[1],
        p1[2] - p1_w * z_axis[2],
    ];
    let p2_cplane_world = [
        p1_cplane_world[0] + du * x_axis[0] + dv * y_axis[0],
        p1_cplane_world[1] + du * x_axis[1] + dv * y_axis[1],
        p1_cplane_world[2] + du * x_axis[2] + dv * y_axis[2],
    ];

    let loc_du = delta_loc[0] * x_axis[0] + delta_loc[1] * x_axis[1] + delta_loc[2] * x_axis[2];
    let loc_dv = delta_loc[0] * y_axis[0] + delta_loc[1] * y_axis[1] + delta_loc[2] * y_axis[2];
    let loc_rel_n = loc_du * n[0] + loc_dv * n[1];
    let normal_world =
        frame_vector_to_world(&frame, [n[0], n[1], 0.0]).ok_or(DimRotatedError::NonFinite)?;

    let dim_line_start = [
        p1_cplane_world[0] + loc_rel_n * normal_world[0],
        p1_cplane_world[1] + loc_rel_n * normal_world[1],
        p1_cplane_world[2] + loc_rel_n * normal_world[2],
    ];
    let dim_line_end = [
        dim_line_start[0] + signed_projection * direction.dir_world[0],
        dim_line_start[1] + signed_projection * direction.dir_world[1],
        dim_line_start[2] + signed_projection * direction.dir_world[2],
    ];
    let half_proj = 0.5 * signed_projection;
    let text_position = [
        dim_line_start[0] + half_proj * direction.dir_world[0],
        dim_line_start[1] + half_proj * direction.dir_world[1],
        dim_line_start[2] + half_proj * direction.dir_world[2],
    ];
    if !is_finite3(p1_cplane_world)
        || !is_finite3(p2_cplane_world)
        || !is_finite3(dim_line_start)
        || !is_finite3(dim_line_end)
        || !is_finite3(text_position)
    {
        return Err(DimRotatedError::NonFinite);
    }

    let formatted_text = format_dimension_text(value, style)?;

    Ok(DimRotatedMeasurement {
        value,
        signed_projection,
        direction,
        p1_cplane_world,
        p2_cplane_world,
        dim_line_start,
        dim_line_end,
        text_position,
        formatted_text,
    })
}

/// Compute a rotated linear dimension directly from exact selected curve/edge endpoints.
/// Refuses [`ExactGeometryKind::DisplayMeshProxy`].
pub fn compute_dim_rotated_from_edge(
    cplane: &CPlane,
    direction: DirectionInput,
    edge: ExactEdgeEndpoints,
    dim_line_loc: Point3,
    style: &AnnotationStyle,
) -> Result<DimRotatedMeasurement, DimRotatedError> {
    let (p1, p2) = validate_exact_edge_endpoints(edge)?;
    compute_dim_rotated(cplane, direction, p1, p2, dim_line_loc, style)
}

/// Compute the next `Continue` dimension chained from `prev_p2` to `next_p` along
/// the fixed `direction` and aligned on the same dimension line as `prev_dim_line_loc`.
pub fn compute_continue_dim_rotated(
    cplane: &CPlane,
    direction: ResolvedDirection,
    prev_p2: Point3,
    next_p: Point3,
    prev_dim_line_loc: Point3,
    style: &AnnotationStyle,
) -> Result<DimRotatedMeasurement, DimRotatedError> {
    compute_dim_rotated_with_resolved(cplane, direction, prev_p2, next_p, prev_dim_line_loc, style)
}

/// Compute a `Baseline` dimension measured from `base_p1` to `next_p` along
/// `direction`, offsetting the dimension line away from `base_p1` by `offset_distance`
/// relative to `base_dim_line_loc`.
pub fn compute_baseline_dim_rotated_at_offset(
    cplane: &CPlane,
    direction: ResolvedDirection,
    base_p1: Point3,
    next_p: Point3,
    base_dim_line_loc: Point3,
    offset_distance: f64,
    style: &AnnotationStyle,
) -> Result<DimRotatedMeasurement, DimRotatedError> {
    let frame = cplane.validated_frame_array()?;
    if !direction.is_consistent_with_cplane(cplane) {
        return Err(DimRotatedError::DegenerateDirection);
    }
    if !is_finite3(base_p1)
        || !is_finite3(next_p)
        || !is_finite3(base_dim_line_loc)
        || !offset_distance.is_finite()
        || offset_distance < 0.0
    {
        return Err(DimRotatedError::NonFinite);
    }
    style.validate()?;

    let x_axis = [frame[3], frame[4], frame[5]];
    let y_axis = [frame[6], frame[7], frame[8]];
    let n = direction.normal_cplane;

    let delta_loc = [
        base_dim_line_loc[0] - base_p1[0],
        base_dim_line_loc[1] - base_p1[1],
        base_dim_line_loc[2] - base_p1[2],
    ];
    if !is_finite3(delta_loc) {
        return Err(DimRotatedError::NonFinite);
    }
    let loc_du = delta_loc[0] * x_axis[0] + delta_loc[1] * x_axis[1] + delta_loc[2] * x_axis[2];
    let loc_dv = delta_loc[0] * y_axis[0] + delta_loc[1] * y_axis[1] + delta_loc[2] * y_axis[2];
    let base_rel_n = loc_du * n[0] + loc_dv * n[1];
    let side = if base_rel_n >= 0.0 { 1.0 } else { -1.0 };
    let total_rel_n = base_rel_n + side * offset_distance;
    if !total_rel_n.is_finite() {
        return Err(DimRotatedError::NonFinite);
    }
    let normal_world =
        frame_vector_to_world(&frame, [n[0], n[1], 0.0]).ok_or(DimRotatedError::NonFinite)?;
    let offset_loc_world = [
        base_p1[0] + total_rel_n * normal_world[0],
        base_p1[1] + total_rel_n * normal_world[1],
        base_p1[2] + total_rel_n * normal_world[2],
    ];
    if !is_finite3(offset_loc_world) {
        return Err(DimRotatedError::NonFinite);
    }

    compute_dim_rotated_with_resolved(cplane, direction, base_p1, next_p, offset_loc_world, style)
}

/// Compute the `step_index`-th (`1, 2, ...`) `Baseline` dimension measured from
/// `base_p1` to `next_p` along `direction`, offsetting the dimension line away
/// from `base_p1` by `step_index * style.baseline_spacing`.
pub fn compute_baseline_dim_rotated(
    cplane: &CPlane,
    direction: ResolvedDirection,
    base_p1: Point3,
    next_p: Point3,
    base_dim_line_loc: Point3,
    step_index: u32,
    style: &AnnotationStyle,
) -> Result<DimRotatedMeasurement, DimRotatedError> {
    style.validate()?;
    compute_baseline_dim_rotated_at_offset(
        cplane,
        direction,
        base_p1,
        next_p,
        base_dim_line_loc,
        (step_index as f64) * style.baseline_spacing,
        style,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angle_zero_and_ninety_match_horizontal_and_vertical() {
        let style = AnnotationStyle::default();
        let p1 = [1.5, -2.0, 0.0];
        let p2 = [11.5, 4.5, 0.0];
        let loc = [0.0, 8.0, 0.0];

        let horiz = compute_dim_rotated(
            &CPlane::WORLD_TOP,
            DirectionInput::AngleDeg(0.0),
            p1,
            p2,
            loc,
            &style,
        );
        let Ok(horiz) = horiz else {
            panic!("horizontal dimension failed");
        };
        assert!((horiz.value - 10.0).abs() <= 1e-12);
        assert_eq!(horiz.formatted_text, "10.00");

        let vert = compute_dim_rotated(
            &CPlane::WORLD_TOP,
            DirectionInput::AngleDeg(90.0),
            p1,
            p2,
            loc,
            &style,
        );
        let Ok(vert) = vert else {
            panic!("vertical dimension failed");
        };
        assert!((vert.value - 6.5).abs() <= 1e-12);
        assert_eq!(vert.formatted_text, "6.50");
    }

    #[test]
    fn angle_45_deg_10_along_x_matches_closed_form() {
        let style = AnnotationStyle {
            precision: 4,
            ..AnnotationStyle::default()
        };
        let res = compute_dim_rotated(
            &CPlane::WORLD_TOP,
            DirectionInput::AngleDeg(45.0),
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [0.0, 5.0, 0.0],
            &style,
        );
        let Ok(m) = res else {
            panic!("45 deg measurement failed");
        };
        let expected = 10.0 * 45.0_f64.to_radians().dcos();
        let rel_err = (m.value - expected).abs() / expected;
        assert!(rel_err <= 1e-12, "value={} expected={expected}", m.value);
        assert_eq!(m.formatted_text, "7.0711");
    }

    #[test]
    fn rejects_display_mesh_proxy_and_degenerate_direction() {
        let style = AnnotationStyle::default();
        let proxy = ExactEdgeEndpoints {
            start: [0.0, 0.0, 0.0],
            end: [10.0, 0.0, 0.0],
            kind: ExactGeometryKind::DisplayMeshProxy,
        };
        let err = compute_dim_rotated_from_edge(
            &CPlane::WORLD_TOP,
            DirectionInput::AngleDeg(0.0),
            proxy,
            [0.0, 2.0, 0.0],
            &style,
        );
        assert_eq!(err, Err(DimRotatedError::DisplayMeshProxyRefused));

        let deg = resolve_direction(
            &CPlane::WORLD_TOP,
            DirectionInput::TwoPoints {
                start: [1.0, 2.0, 0.0],
                end: [1.0, 2.0, 5.0],
            },
        );
        assert_eq!(deg, Err(DimRotatedError::DegenerateDirection));
    }
}
