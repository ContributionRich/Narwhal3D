//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact ordinate dimension math, CPlane projection, analytic hole/edge center
//! resolution, kinked leader geometry, and display formatting via `unitformat`.
//!
//! All measured values are computed from exact coordinates or exact analytic
//! master geometry (never from tessellated display proxy meshes), stored as
//! exact unrounded `f64` magnitudes (`>= 0.0`, never negative), and rounded only
//! at text-format time through `crate::unitformat`.

use crate::cplane;
use crate::unitformat::{self, DisplayMode, UnitFormatError};

/// Three-dimensional point or vector in world coordinates `[x, y, z]`.
pub type Point3 = [f64; 3];

/// Two-dimensional point in active CPlane coordinates `[u, v]`.
pub type Point2 = [f64; 2];

const ALIGNED_TOL: f64 = 1.0e-9;
const AXIS_PARALLEL_TOL: f64 = 1.0e-14;
const FRAME_Z_TOL: f64 = 1.0e-6;

/// Errors returned by ordinate dimension geometry or formatting operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DimOrdinateError {
    NonFiniteInput,
    DegenerateCPlane,
    CPlaneNotOrthonormal,
    InvalidCylinderAxis,
    InvalidRadius,
    InvalidKinkOffset,
    InvalidAnnotationStyle,
    DisplayProxyNotExact,
    NegativeOrdinateValue,
    FormatError(UnitFormatError),
}

impl From<UnitFormatError> for DimOrdinateError {
    fn from(err: UnitFormatError) -> Self {
        Self::FormatError(err)
    }
}

/// Active construction plane frame `[origin, x_axis, y_axis, z_axis]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CPlaneFrame {
    pub origin: Point3,
    pub x_axis: Point3,
    pub y_axis: Point3,
    pub z_axis: Point3,
}

impl CPlaneFrame {
    /// Standard World Top construction plane.
    pub const WORLD_TOP: Self = Self {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };

    /// Validate finiteness and right-handed orthonormality, returning an
    /// orthonormalized 9-double frame `[origin, ux, uy_perp]` for `crate::cplane`.
    pub fn validate(&self) -> Result<[f64; 9], DimOrdinateError> {
        if !finite3(self.origin)
            || !finite3(self.x_axis)
            || !finite3(self.y_axis)
            || !finite3(self.z_axis)
        {
            return Err(DimOrdinateError::NonFiniteInput);
        }
        let packed = cplane::frame_init(self.origin, self.x_axis, self.y_axis).map_err(|code| {
            if code == cplane::ERR_NOT_PERPENDICULAR {
                DimOrdinateError::CPlaneNotOrthonormal
            } else {
                DimOrdinateError::DegenerateCPlane
            }
        })?;
        let ux = [packed[3], packed[4], packed[5]];
        let uy = [packed[6], packed[7], packed[8]];
        let xy = cplane::dot(ux, uy).ok_or(DimOrdinateError::NonFiniteInput)?;
        let uy_perp = if xy == 0.0 {
            uy
        } else {
            let [ux0, ux1, ux2] = ux;
            let [uy0, uy1, uy2] = uy;
            normalize_direction([uy0 - xy * ux0, uy1 - xy * ux1, uy2 - xy * ux2])
                .ok_or(DimOrdinateError::DegenerateCPlane)?
        };
        let expected_z = cplane::cross(ux, uy_perp).ok_or(DimOrdinateError::DegenerateCPlane)?;
        let uz = normalize_direction(self.z_axis).ok_or(DimOrdinateError::DegenerateCPlane)?;
        let [ex, ey, ez] = expected_z;
        let [zx, zy, zz] = uz;
        if (ex - zx).abs() > FRAME_Z_TOL
            || (ey - zy).abs() > FRAME_Z_TOL
            || (ez - zz).abs() > FRAME_Z_TOL
        {
            return Err(DimOrdinateError::CPlaneNotOrthonormal);
        }
        let [ox, oy, oz] = self.origin;
        let [ux0, ux1, ux2] = ux;
        let [vy0, vy1, vy2] = uy_perp;
        Ok([ox, oy, oz, ux0, ux1, ux2, vy0, vy1, vy2])
    }

    /// Project a world point into CPlane `(u, v)` coordinates.
    pub fn project_world_to_uv(&self, world_point: Point3) -> Result<Point2, DimOrdinateError> {
        if !finite3(world_point) {
            return Err(DimOrdinateError::NonFiniteInput);
        }
        let packed = self.validate()?;
        let [u, v, _w] = cplane::frame_from_world(&packed, world_point)
            .ok_or(DimOrdinateError::NonFiniteInput)?;
        Ok([u, v])
    }

    /// Map a CPlane `(u, v)` point on the construction plane (`w = 0`) to world coordinates.
    pub fn uv_to_world(&self, uv: Point2) -> Result<Point3, DimOrdinateError> {
        let [u, v] = uv;
        if !u.is_finite() || !v.is_finite() {
            return Err(DimOrdinateError::NonFiniteInput);
        }
        let packed = self.validate()?;
        cplane::frame_to_world(&packed, [u, v, 0.0]).ok_or(DimOrdinateError::NonFiniteInput)
    }
}

/// Resolved ordinate measurement direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrdinateAxis {
    /// Measures `|u_feature - u_base|` along the CPlane X axis (leader runs mostly along V).
    X,
    /// Measures `|v_feature - v_base|` along the CPlane Y axis (leader runs mostly along U).
    Y,
}

/// User-selectable datum axis mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum OrdinateDatumMode {
    /// Automatically choose X ordinate when `|dv| >= |du|`, Y ordinate when `|du| > |dv|`.
    #[default]
    Auto,
    /// Force X ordinate measurement regardless of leader orientation.
    XDatum,
    /// Force Y ordinate measurement regardless of leader orientation.
    YDatum,
}

/// Annotation style settings used for ordinate dimension display formatting.
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotationStyle {
    pub name: String,
    pub display_mode: DisplayMode,
    pub precision: i64,
    pub text_height: f64,
    pub arrow_size: f64,
}

impl Default for AnnotationStyle {
    fn default() -> Self {
        Self {
            name: "Default".to_owned(),
            display_mode: DisplayMode::Decimal,
            precision: 2,
            text_height: 3.0,
            arrow_size: 1.5,
        }
    }
}

impl AnnotationStyle {
    /// Validate annotation style invariants and formatting parameters.
    pub fn validate(&self) -> Result<(), DimOrdinateError> {
        if self.name.trim().is_empty() {
            return Err(DimOrdinateError::InvalidAnnotationStyle);
        }
        if !self.text_height.is_finite()
            || self.text_height <= 0.0
            || !self.arrow_size.is_finite()
            || self.arrow_size < 0.0
        {
            return Err(DimOrdinateError::InvalidAnnotationStyle);
        }
        unitformat::format_checked(0.0, self.display_mode, self.precision)?;
        Ok(())
    }
}

/// Exact geometric origin of the dimensioned feature.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ExactFeatureTarget {
    /// Explicit world point.
    Point(Point3),
    /// Exact analytic circular edge (center, plane normal, radius).
    ExactCircleEdge {
        center: Point3,
        normal: Point3,
        radius: f64,
    },
    /// Exact analytic cylinder master surface representing a hole or boss.
    ExactCylinderMaster {
        axis_origin: Point3,
        axis_direction: Point3,
        radius: f64,
        /// Optional signed distance along `unit(axis_direction)` from `axis_origin`.
        /// When `None`, the exact center is where the cylinder axis pierces the active CPlane
        /// (or `axis_origin` if the axis is parallel to the CPlane).
        axial_offset: Option<f64>,
    },
    /// Explicit sentinel for a tessellated display proxy mesh; always refused for measurement.
    DisplayProxyMesh,
}

/// Provenance tag confirming the exact geometry used to compute the ordinate value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExactGeometrySource {
    Point,
    AnalyticCircleEdge,
    AnalyticCylinderMaster,
}

/// Input specification for computing a single ordinate dimension.
#[derive(Clone, Debug, PartialEq)]
pub struct OrdinateDimensionSpec {
    pub cplane: CPlaneFrame,
    pub feature: ExactFeatureTarget,
    /// Optional run-local basepoint in world coordinates. `None` uses `cplane.origin`.
    pub basepoint: Option<Point3>,
    pub leader_end: Point3,
    pub datum_mode: OrdinateDatumMode,
    pub kink_offset: f64,
    pub style: AnnotationStyle,
}

/// Computed ordinate dimension with exact unrounded value, leader polyline, and formatted text.
#[derive(Clone, Debug, PartialEq)]
pub struct OrdinateDimension {
    pub axis: OrdinateAxis,
    /// Exact unrounded non-negative ordinate magnitude (`>= 0.0`).
    pub value: f64,
    pub formatted_text: String,
    pub feature_world: Point3,
    pub feature_uv: Point2,
    pub basepoint_world: Point3,
    pub basepoint_uv: Point2,
    pub leader_end_uv: Point2,
    pub leader_cplane: Vec<Point2>,
    pub leader_world: Vec<Point3>,
    pub source: ExactGeometrySource,
    pub style_name: String,
}

impl OrdinateDimension {
    /// Format the stored exact unrounded value using the supplied display mode and precision.
    pub fn format_with(
        &self,
        mode: DisplayMode,
        precision: i64,
    ) -> Result<String, DimOrdinateError> {
        format_ordinate_value(self.value, mode, precision)
    }
}

#[inline]
fn finite3(p: Point3) -> bool {
    let [x, y, z] = p;
    x.is_finite() && y.is_finite() && z.is_finite()
}

#[inline]
fn finite2(p: Point2) -> bool {
    let [u, v] = p;
    u.is_finite() && v.is_finite()
}

#[inline]
fn normalize_zero(v: f64) -> f64 {
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

/// Normalize any finite nonzero 3D vector independently of its magnitude.
fn normalize_direction(v: Point3) -> Option<Point3> {
    if !finite3(v) {
        return None;
    }
    let [vx, vy, vz] = v;
    let max_abs = vx.abs().max(vy.abs()).max(vz.abs());
    if max_abs == 0.0 || !max_abs.is_finite() {
        return None;
    }
    let sx = vx / max_abs;
    let sy = vy / max_abs;
    let sz = vz / max_abs;
    let len = (sx * sx + sy * sy + sz * sz).sqrt();
    if !len.is_finite() || len == 0.0 {
        return None;
    }
    let out = [sx / len, sy / len, sz / len];
    finite3(out).then_some(out)
}

/// Resolve the exact feature center point in world coordinates, refusing tessellated proxies.
pub fn resolve_exact_feature_center(
    target: &ExactFeatureTarget,
    cplane_frame: &CPlaneFrame,
) -> Result<(Point3, ExactGeometrySource), DimOrdinateError> {
    let packed = cplane_frame.validate()?;
    match *target {
        ExactFeatureTarget::Point(pt) => {
            if !finite3(pt) {
                return Err(DimOrdinateError::NonFiniteInput);
            }
            Ok((pt, ExactGeometrySource::Point))
        }
        ExactFeatureTarget::ExactCircleEdge {
            center,
            normal,
            radius,
        } => {
            if !finite3(center) || !finite3(normal) || !radius.is_finite() {
                return Err(DimOrdinateError::NonFiniteInput);
            }
            if radius <= 0.0 {
                return Err(DimOrdinateError::InvalidRadius);
            }
            let _ = normalize_direction(normal).ok_or(DimOrdinateError::InvalidCylinderAxis)?;
            Ok((center, ExactGeometrySource::AnalyticCircleEdge))
        }
        ExactFeatureTarget::ExactCylinderMaster {
            axis_origin,
            axis_direction,
            radius,
            axial_offset,
        } => {
            if !finite3(axis_origin) || !finite3(axis_direction) || !radius.is_finite() {
                return Err(DimOrdinateError::NonFiniteInput);
            }
            if radius <= 0.0 {
                return Err(DimOrdinateError::InvalidRadius);
            }
            let unit_axis =
                normalize_direction(axis_direction).ok_or(DimOrdinateError::InvalidCylinderAxis)?;
            let center = if let Some(offset) = axial_offset {
                if !offset.is_finite() {
                    return Err(DimOrdinateError::NonFiniteInput);
                }
                let [ox, oy, oz] = axis_origin;
                let [ax, ay, az] = unit_axis;
                [ox + offset * ax, oy + offset * ay, oz + offset * az]
            } else {
                let ux = [packed[3], packed[4], packed[5]];
                let uy = [packed[6], packed[7], packed[8]];
                let plane_z = cplane::cross(ux, uy).ok_or(DimOrdinateError::DegenerateCPlane)?;
                let denom =
                    cplane::dot(unit_axis, plane_z).ok_or(DimOrdinateError::NonFiniteInput)?;
                if denom.abs() > AXIS_PARALLEL_TOL {
                    let [px, py, pz] = cplane_frame.origin;
                    let [ox, oy, oz] = axis_origin;
                    let delta = [px - ox, py - oy, pz - oz];
                    let numer =
                        cplane::dot(delta, plane_z).ok_or(DimOrdinateError::NonFiniteInput)?;
                    let t = numer / denom;
                    if !t.is_finite() {
                        return Err(DimOrdinateError::NonFiniteInput);
                    }
                    let [ax, ay, az] = unit_axis;
                    [ox + t * ax, oy + t * ay, oz + t * az]
                } else {
                    axis_origin
                }
            };
            if !finite3(center) {
                return Err(DimOrdinateError::NonFiniteInput);
            }
            Ok((center, ExactGeometrySource::AnalyticCylinderMaster))
        }
        ExactFeatureTarget::DisplayProxyMesh => Err(DimOrdinateError::DisplayProxyNotExact),
    }
}

/// Choose the ordinate axis from datum mode and leader direction in CPlane `(u, v)`.
///
/// In `Auto` mode:
/// - mostly vertical leader (`|dv| >= |du|`) selects `OrdinateAxis::X`;
/// - mostly horizontal leader (`|du| > |dv|`) selects `OrdinateAxis::Y`.
pub fn select_ordinate_axis(
    datum_mode: OrdinateDatumMode,
    feature_uv: Point2,
    leader_uv: Point2,
) -> Result<OrdinateAxis, DimOrdinateError> {
    if !finite2(feature_uv) || !finite2(leader_uv) {
        return Err(DimOrdinateError::NonFiniteInput);
    }
    Ok(match datum_mode {
        OrdinateDatumMode::XDatum => OrdinateAxis::X,
        OrdinateDatumMode::YDatum => OrdinateAxis::Y,
        OrdinateDatumMode::Auto => {
            let [fu, fv] = feature_uv;
            let [lu, lv] = leader_uv;
            let mut du = (lu - fu).abs();
            let mut dv = (lv - fv).abs();
            if !du.is_finite() || !dv.is_finite() {
                du = (lu * 0.25 - fu * 0.25).abs();
                dv = (lv * 0.25 - fv * 0.25).abs();
            }
            if dv >= du {
                OrdinateAxis::X
            } else {
                OrdinateAxis::Y
            }
        }
    })
}

/// Compute the absolute ordinate magnitude (`>= 0.0`, never negative) along `axis`.
pub fn compute_ordinate_value(
    axis: OrdinateAxis,
    feature_uv: Point2,
    base_uv: Point2,
) -> Result<f64, DimOrdinateError> {
    if !finite2(feature_uv) || !finite2(base_uv) {
        return Err(DimOrdinateError::NonFiniteInput);
    }
    let [fu, fv] = feature_uv;
    let [bu, bv] = base_uv;
    let raw = match axis {
        OrdinateAxis::X => (fu - bu).abs(),
        OrdinateAxis::Y => (fv - bv).abs(),
    };
    if !raw.is_finite() {
        return Err(DimOrdinateError::NonFiniteInput);
    }
    Ok(normalize_zero(raw))
}

/// Build the leader polyline in CPlane `(u, v)` coordinates.
///
/// Produces a 2-point straight leader when the leader end is aligned with the
/// feature coordinate along the measured axis, or a 4-point (3-segment) kinked
/// leader using `kink_offset` when offset laterally.
pub fn compute_leader_polyline_uv(
    axis: OrdinateAxis,
    feature_uv: Point2,
    leader_uv: Point2,
    kink_offset: f64,
) -> Result<Vec<Point2>, DimOrdinateError> {
    if !finite2(feature_uv) || !finite2(leader_uv) {
        return Err(DimOrdinateError::NonFiniteInput);
    }
    if !kink_offset.is_finite() || kink_offset < 0.0 {
        return Err(DimOrdinateError::InvalidKinkOffset);
    }
    let [fu, fv] = feature_uv;
    let [lu, lv] = leader_uv;
    let du = lu - fu;
    let dv = lv - fv;

    match axis {
        OrdinateAxis::X => {
            if du.abs() <= ALIGNED_TOL {
                return Ok(vec![feature_uv, leader_uv]);
            }
            let span = dv.abs();
            let (v_k1, v_k2) = if kink_offset > 0.0 && (span > 0.0 || !dv.is_finite()) {
                let s = if lv >= fv { 1.0 } else { -1.0 };
                let third_span = if span.is_finite() {
                    span / 3.0
                } else {
                    (0.5 * lv - 0.5 * fv).abs() * (2.0 / 3.0)
                };
                let step = kink_offset.min(third_span);
                let v_k2 = lv - s * step;
                let v_k1 = v_k2 - s * step;
                (v_k1, v_k2)
            } else {
                let v_mid = 0.5 * fv + 0.5 * lv;
                (v_mid, v_mid)
            };
            let pts = vec![feature_uv, [fu, v_k1], [lu, v_k2], leader_uv];
            if !pts.iter().all(|&p| finite2(p)) {
                return Err(DimOrdinateError::NonFiniteInput);
            }
            Ok(pts)
        }
        OrdinateAxis::Y => {
            if dv.abs() <= ALIGNED_TOL {
                return Ok(vec![feature_uv, leader_uv]);
            }
            let span = du.abs();
            let (u_k1, u_k2) = if kink_offset > 0.0 && (span > 0.0 || !du.is_finite()) {
                let s = if lu >= fu { 1.0 } else { -1.0 };
                let third_span = if span.is_finite() {
                    span / 3.0
                } else {
                    (0.5 * lu - 0.5 * fu).abs() * (2.0 / 3.0)
                };
                let step = kink_offset.min(third_span);
                let u_k2 = lu - s * step;
                let u_k1 = u_k2 - s * step;
                (u_k1, u_k2)
            } else {
                let u_mid = 0.5 * fu + 0.5 * lu;
                (u_mid, u_mid)
            };
            let pts = vec![feature_uv, [u_k1, fv], [u_k2, lv], leader_uv];
            if !pts.iter().all(|&p| finite2(p)) {
                return Err(DimOrdinateError::NonFiniteInput);
            }
            Ok(pts)
        }
    }
}

/// Format an exact non-negative ordinate value through `crate::unitformat`.
pub fn format_ordinate_value(
    value: f64,
    mode: DisplayMode,
    precision: i64,
) -> Result<String, DimOrdinateError> {
    if !value.is_finite() {
        return Err(DimOrdinateError::NonFiniteInput);
    }
    if value < 0.0 {
        return Err(DimOrdinateError::NegativeOrdinateValue);
    }
    Ok(unitformat::format_checked(
        normalize_zero(value),
        mode,
        precision,
    )?)
}

/// Compute a complete ordinate dimension from an exact specification.
pub fn compute_ordinate_dimension(
    spec: &OrdinateDimensionSpec,
) -> Result<OrdinateDimension, DimOrdinateError> {
    spec.cplane.validate()?;
    spec.style.validate()?;
    if !finite3(spec.leader_end) {
        return Err(DimOrdinateError::NonFiniteInput);
    }
    if !spec.kink_offset.is_finite() || spec.kink_offset < 0.0 {
        return Err(DimOrdinateError::InvalidKinkOffset);
    }

    let (feature_world, source) = resolve_exact_feature_center(&spec.feature, &spec.cplane)?;
    let basepoint_world = match spec.basepoint {
        Some(pt) => {
            if !finite3(pt) {
                return Err(DimOrdinateError::NonFiniteInput);
            }
            pt
        }
        None => spec.cplane.origin,
    };

    let feature_uv = spec.cplane.project_world_to_uv(feature_world)?;
    let basepoint_uv = spec.cplane.project_world_to_uv(basepoint_world)?;
    let leader_end_uv = spec.cplane.project_world_to_uv(spec.leader_end)?;

    let axis = select_ordinate_axis(spec.datum_mode, feature_uv, leader_end_uv)?;
    let value = compute_ordinate_value(axis, feature_uv, basepoint_uv)?;
    let leader_cplane =
        compute_leader_polyline_uv(axis, feature_uv, leader_end_uv, spec.kink_offset)?;

    let mut leader_world = Vec::with_capacity(leader_cplane.len());
    for &uv in &leader_cplane {
        leader_world.push(spec.cplane.uv_to_world(uv)?);
    }

    let formatted_text =
        format_ordinate_value(value, spec.style.display_mode, spec.style.precision)?;

    Ok(OrdinateDimension {
        axis,
        value,
        formatted_text,
        feature_world,
        feature_uv,
        basepoint_world,
        basepoint_uv,
        leader_end_uv,
        leader_cplane,
        leader_world,
        source,
        style_name: spec.style.name.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world_spec(
        feature: ExactFeatureTarget,
        basepoint: Option<Point3>,
        leader_end: Point3,
        datum_mode: OrdinateDatumMode,
        kink_offset: f64,
    ) -> OrdinateDimensionSpec {
        OrdinateDimensionSpec {
            cplane: CPlaneFrame::WORLD_TOP,
            feature,
            basepoint,
            leader_end,
            datum_mode,
            kink_offset,
            style: AnnotationStyle::default(),
        }
    }

    #[test]
    fn auto_axis_and_absolute_values_for_positive_and_negative_quadrants() {
        let p1 = ExactFeatureTarget::Point([25.0, 10.0, 0.0]);
        let p2 = ExactFeatureTarget::Point([-5.0, 40.0, 0.0]);

        let x1 = compute_ordinate_dimension(&world_spec(
            p1,
            None,
            [25.0, 30.0, 0.0],
            OrdinateDatumMode::Auto,
            1.0,
        ))
        .expect("x1 ordinate");
        assert_eq!(x1.axis, OrdinateAxis::X);
        assert_eq!(x1.value, 25.0);
        assert_eq!(x1.formatted_text, "25.00");

        let x2 = compute_ordinate_dimension(&world_spec(
            p2,
            None,
            [-5.0, 60.0, 0.0],
            OrdinateDatumMode::Auto,
            1.0,
        ))
        .expect("x2 ordinate");
        assert_eq!(x2.axis, OrdinateAxis::X);
        assert_eq!(x2.value, 5.0);
        assert!(x2.value >= 0.0);
        assert_eq!(x2.formatted_text, "5.00");

        let y1 = compute_ordinate_dimension(&world_spec(
            p1,
            None,
            [50.0, 10.0, 0.0],
            OrdinateDatumMode::Auto,
            1.0,
        ))
        .expect("y1 ordinate");
        assert_eq!(y1.axis, OrdinateAxis::Y);
        assert_eq!(y1.value, 10.0);
        assert_eq!(y1.formatted_text, "10.00");

        let y2 = compute_ordinate_dimension(&world_spec(
            p2,
            None,
            [20.0, 40.0, 0.0],
            OrdinateDatumMode::Auto,
            1.0,
        ))
        .expect("y2 ordinate");
        assert_eq!(y2.axis, OrdinateAxis::Y);
        assert_eq!(y2.value, 40.0);
        assert_eq!(y2.formatted_text, "40.00");
    }

    #[test]
    fn tilted_cplane_projects_and_measures_in_cplane_uv() {
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let frame = CPlaneFrame {
            origin: [10.0, 0.0, 0.0],
            x_axis: [s, s, 0.0],
            y_axis: [-s, s, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };
        // Feature at (u=12, v=7, w=5) in this CPlane
        let feature_world = [10.0 + 12.0 * s - 7.0 * s, 12.0 * s + 7.0 * s, 5.0];
        let leader_world = [10.0 + 12.0 * s - 25.0 * s, 12.0 * s + 25.0 * s, 0.0];
        let dim = compute_ordinate_dimension(&OrdinateDimensionSpec {
            cplane: frame,
            feature: ExactFeatureTarget::Point(feature_world),
            basepoint: None,
            leader_end: leader_world,
            datum_mode: OrdinateDatumMode::Auto,
            kink_offset: 1.5,
            style: AnnotationStyle::default(),
        })
        .expect("tilted cplane ordinate");
        assert_eq!(dim.axis, OrdinateAxis::X);
        assert!((dim.value - 12.0).abs() <= 1e-12);
    }

    #[test]
    fn display_proxy_mesh_is_refused_while_exact_cylinder_succeeds() {
        let err = resolve_exact_feature_center(
            &ExactFeatureTarget::DisplayProxyMesh,
            &CPlaneFrame::WORLD_TOP,
        )
        .expect_err("display proxy must be refused");
        assert_eq!(err, DimOrdinateError::DisplayProxyNotExact);

        let (center, src) = resolve_exact_feature_center(
            &ExactFeatureTarget::ExactCylinderMaster {
                axis_origin: [12.3456789012, -4.5, 8.0],
                axis_direction: [0.0, 0.0, -3.0],
                radius: 2.5,
                axial_offset: None,
            },
            &CPlaneFrame::WORLD_TOP,
        )
        .expect("exact cylinder center");
        assert_eq!(src, ExactGeometrySource::AnalyticCylinderMaster);
        assert!((center[0] - 12.3456789012).abs() <= 1e-12);
        assert!((center[1] - (-4.5)).abs() <= 1e-12);
        assert!((center[2] - 0.0).abs() <= 1e-12);
    }

    #[test]
    fn leader_straight_when_aligned_and_kinked_when_offset() {
        let straight = compute_leader_polyline_uv(OrdinateAxis::X, [10.0, 5.0], [10.0, 25.0], 2.0)
            .expect("aligned leader");
        assert_eq!(straight, vec![[10.0, 5.0], [10.0, 25.0]]);

        let kinked = compute_leader_polyline_uv(OrdinateAxis::X, [10.0, 5.0], [14.0, 25.0], 2.0)
            .expect("kinked leader");
        assert_eq!(
            kinked,
            vec![[10.0, 5.0], [10.0, 21.0], [14.0, 23.0], [14.0, 25.0]]
        );
    }

    #[test]
    fn unrounded_f64_preserved_and_rounded_only_at_format_time() {
        let exact_u = 12.345678901234;
        let dim = compute_ordinate_dimension(&world_spec(
            ExactFeatureTarget::Point([exact_u, 0.0, 0.0]),
            None,
            [exact_u, 15.0, 0.0],
            OrdinateDatumMode::XDatum,
            1.0,
        ))
        .expect("exact value");
        assert!((dim.value - exact_u).abs() <= 1e-12);
        assert_eq!(dim.formatted_text, "12.35");
        assert_eq!(
            dim.format_with(DisplayMode::Decimal, 6).expect("6 places"),
            "12.345679"
        );
        assert_eq!(
            dim.format_with(DisplayMode::Fractional, 16)
                .expect("fractional"),
            "12-3/8"
        );
    }
}
