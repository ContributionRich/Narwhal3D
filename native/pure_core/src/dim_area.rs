//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact live-field area annotation engine for `DimArea` (Issue #955).
//!
//! Computes exact unrounded `f64` areas from exact geometry via
//! [`crate::planar_area`] (Green's theorem Gauss-Legendre quadrature on closed
//! planar curves) and [`crate::surface_mass`] (tensor-product Gauss-Legendre
//! quadrature on exact NURBS surfaces), plus [`crate::surface_record::Analytic`]
//! for encoded analytic surfaces (`ON_PlaneSurface`, `ON_RevSurface`,
//! `ON_Extrusion`).
//!
//! Display proxy meshes attached to exact surfaces, polysurfaces, or faces are
//! strictly ignored during exact integration. Explicit `Mesh` objects are
//! accepted and explicitly labelled as `mesh area`.
//!
//! Formatting happens exclusively at render time through [`crate::unitformat`];
//! [`AreaField`] retains the exact unrounded `f64` area and supports live
//! recomputation on target geometry edits or explicit missing-target marking
//! when the referenced object or sub-face is deleted.

use crate::nearest::{Nurbs, MAX_ORDER};
use crate::nurbs_record::{read_surface, SurfaceRecord, MAX_SURFACE_CVS};
use crate::offset::{is_closed, knot_vector_is_valid, points_are_coincident};
use crate::planar_area::{
    gauss_legendre, newell_plane, nurbs_planar_area_and_plane, record_planar_area_and_plane,
    PlanarCurveAreaError,
};
use crate::surface_mass::integrate_surface;
use crate::surface_record::{self, Analytic};
use crate::unitformat::{format_checked, DisplayMode, UnitFormatError};
use std::f64::consts::FRAC_1_SQRT_2;

/// Displayed text when a live area field's target object or sub-face has been deleted.
pub const MISSING_FIELD_TEXT: &str = "<missing>";

/// Displayed text when a live area field's target was edited into invalid geometry.
pub const INVALID_FIELD_TEXT: &str = "<invalid>";

/// Label appended when the measured target is a mesh object.
pub const MESH_AREA_LABEL: &str = "mesh area";

const ANALYTIC_LOW_ORDER: usize = 8;
const ANALYTIC_HIGH_ORDER: usize = 16;
const ANALYTIC_MAX_SUBDIV_DEPTH: usize = 4;
const ANALYTIC_SUBDIV_REL_TOL: f64 = 1e-11;

/// Three-dimensional coordinate or vector `[x, y, z]`.
pub type Point3 = [f64; 3];

/// Stable 16-byte object identifier.
pub type ObjectId = [u8; 16];

/// Sub-object kind for component references such as a polysurface face.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComponentKind {
    Face,
    Edge,
    Vertex,
}

/// Stable reference to a sub-object component within an owning object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComponentRef {
    pub owner_id: ObjectId,
    pub kind: ComponentKind,
    pub occurrence: u32,
    pub revision: u64,
}

/// Stable target reference stored inside a live [`AreaField`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AreaTargetRef {
    pub object_id: ObjectId,
    pub revision: u64,
    pub component: Option<ComponentRef>,
}

/// Kind of geometry measured by an [`AreaField`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AreaSourceKind {
    ClosedPlanarCurve,
    Surface,
    Polysurface,
    PolysurfaceFace,
    Hatch,
    Mesh,
}

/// Errors returned by exact area computation, validation, or rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AreaError {
    CurveNotClosed,
    CurveNotPlanar,
    NonCoplanarHole,
    DegenerateArea,
    InvalidSurface,
    InvalidMesh,
    EmptyPolysurface,
    NonFiniteInput,
    UnrecognisedRecord,
    InvalidStyle,
    InvalidPlacement,
    FormatFailed,
}

/// Specification of a closed planar curve for exact area integration.
#[derive(Clone, Debug, PartialEq)]
pub enum ClosedPlanarCurveSpec {
    /// NURBS curve in openNURBS layout (`cv_count + order - 2` knots,
    /// homogeneous `(w*x, w*y, w*z, w)` control points).
    Nurbs {
        order: usize,
        knots: Vec<f64>,
        cvs: Vec<f64>,
        rational: bool,
    },
    /// Closed 3-D polyline (`points.len() >= 4` with first and last coincident).
    Polyline { points: Vec<Point3> },
    /// Encoded openNURBS curve record (`ON_NurbsCurve`, plus optional
    /// `ON_PolyCurve` / `ON_PolylineCurve` shape record).
    EncodedRecord {
        shape: Vec<u8>,
        nurbs_record: Vec<u8>,
    },
    /// Exact analytic circle defined by center, plane normal, and radius.
    AnalyticCircle {
        center: Point3,
        normal: Point3,
        radius: f64,
    },
}

impl ClosedPlanarCurveSpec {
    /// Constructs an exact 9-CV rational degree-2 NURBS circle in an arbitrary plane.
    pub fn rational_circle(center: Point3, normal: Point3, radius: f64) -> Result<Self, AreaError> {
        if !center.iter().chain(&normal).all(|v| v.is_finite())
            || !radius.is_finite()
            || radius <= 0.0
        {
            return Err(AreaError::NonFiniteInput);
        }
        let n_len = norm(normal);
        if n_len <= 1e-12 {
            return Err(AreaError::DegenerateArea);
        }
        let nrm = [normal[0] / n_len, normal[1] / n_len, normal[2] / n_len];
        let (ex, ey) = plane_basis(nrm).ok_or(AreaError::DegenerateArea)?;
        let s = FRAC_1_SQRT_2;
        let ring = [
            (1.0, 0.0, 1.0),
            (1.0, 1.0, s),
            (0.0, 1.0, 1.0),
            (-1.0, 1.0, s),
            (-1.0, 0.0, 1.0),
            (-1.0, -1.0, s),
            (0.0, -1.0, 1.0),
            (1.0, -1.0, s),
            (1.0, 0.0, 1.0),
        ];
        let mut cvs = Vec::with_capacity(9 * 4);
        for &(cx, cy, w) in &ring {
            let x = center[0] + radius * (cx * ex[0] + cy * ey[0]);
            let y = center[1] + radius * (cx * ex[1] + cy * ey[1]);
            let z = center[2] + radius * (cx * ex[2] + cy * ey[2]);
            cvs.extend_from_slice(&[x * w, y * w, z * w, w]);
        }
        Ok(Self::Nurbs {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
            cvs,
            rational: true,
        })
    }
}

/// Owned untrimmed 3-D NURBS surface specification matching openNURBS layout.
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceRecordData {
    pub rational: bool,
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub knots: [Vec<f64>; 2],
    pub cvs: Vec<f64>,
}

impl SurfaceRecordData {
    /// Constructs a non-rational bilinear quad face from four corner points.
    pub fn bilinear_quad(p00: Point3, p10: Point3, p01: Point3, p11: Point3) -> Self {
        let mut cvs = Vec::with_capacity(12);
        cvs.extend_from_slice(&p00);
        cvs.extend_from_slice(&p01);
        cvs.extend_from_slice(&p10);
        cvs.extend_from_slice(&p11);
        Self {
            rational: false,
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
            cvs,
        }
    }

    /// Constructs an exact rational NURBS cylinder wall from base center, axis, radius, and height.
    pub fn rational_cylinder_wall(
        base_center: Point3,
        axis: Point3,
        radius: f64,
        height: f64,
    ) -> Result<Self, AreaError> {
        if !base_center.iter().chain(&axis).all(|v| v.is_finite())
            || !radius.is_finite()
            || !height.is_finite()
            || radius <= 0.0
            || height <= 0.0
        {
            return Err(AreaError::InvalidSurface);
        }
        let a_len = norm(axis);
        if a_len <= 1e-12 {
            return Err(AreaError::InvalidSurface);
        }
        let az = [axis[0] / a_len, axis[1] / a_len, axis[2] / a_len];
        let (ex, ey) = plane_basis(az).ok_or(AreaError::InvalidSurface)?;
        let s = FRAC_1_SQRT_2;
        let circle = [
            (1.0, 0.0, 1.0),
            (1.0, 1.0, s),
            (0.0, 1.0, 1.0),
            (-1.0, 1.0, s),
            (-1.0, 0.0, 1.0),
            (-1.0, -1.0, s),
            (0.0, -1.0, 1.0),
            (1.0, -1.0, s),
            (1.0, 0.0, 1.0),
        ];
        let mut cvs = Vec::with_capacity(9 * 2 * 4);
        for &(cx, cy, w) in &circle {
            let rx = radius * (cx * ex[0] + cy * ey[0]);
            let ry = radius * (cx * ex[1] + cy * ey[1]);
            let rz = radius * (cx * ex[2] + cy * ey[2]);
            let p0 = [
                base_center[0] + rx,
                base_center[1] + ry,
                base_center[2] + rz,
            ];
            let p1 = [
                p0[0] + height * az[0],
                p0[1] + height * az[1],
                p0[2] + height * az[2],
            ];
            cvs.extend_from_slice(&[p0[0] * w, p0[1] * w, p0[2] * w, w]);
            cvs.extend_from_slice(&[p1[0] * w, p1[1] * w, p1[2] * w, w]);
        }
        Ok(Self {
            rational: true,
            order: [3, 2],
            count: [9, 2],
            knots: [
                vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
                vec![0.0, 1.0],
            ],
            cvs,
        })
    }

    fn to_record(&self) -> SurfaceRecord {
        SurfaceRecord {
            rational: self.rational,
            order: self.order,
            count: self.count,
            knots: self.knots.clone(),
            cvs: self.cvs.clone(),
        }
    }
}

/// Exact face representation of a surface or polysurface master face.
#[derive(Clone, Debug, PartialEq)]
pub enum ExactFace {
    /// Untrimmed 3-D NURBS surface integrated via [`crate::surface_mass`].
    /// Trimmed non-planar faces must not be passed as untrimmed surfaces.
    NurbsSurface {
        surface: SurfaceRecordData,
        orientation_reversed: bool,
    },
    /// Encoded untrimmed openNURBS `ON_NurbsSurface` record integrated via [`crate::surface_mass`].
    EncodedNurbsSurface {
        record: Vec<u8>,
        orientation_reversed: bool,
    },
    /// Encoded openNURBS analytic surface (`ON_PlaneSurface`, `ON_RevSurface`,
    /// `ON_Extrusion`) integrated via tensor-product Gauss-Legendre quadrature.
    EncodedAnalyticSurface { record: Vec<u8> },
    /// Planar trimmed face bounded by an outer closed planar loop and optional holes.
    PlanarTrimmed {
        outer: ClosedPlanarCurveSpec,
        holes: Vec<ClosedPlanarCurveSpec>,
    },
}

/// Triangle mesh geometry.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshData {
    pub vertices: Vec<Point3>,
    pub triangles: Vec<[u32; 3]>,
}

/// Supported geometry targets for `DimArea`.
#[derive(Clone, Debug, PartialEq)]
pub enum AreaGeometry {
    ClosedPlanarCurve(ClosedPlanarCurveSpec),
    Surface {
        face: ExactFace,
        /// Optional coarse display proxy mesh attached to the master surface.
        /// Exact integration ignores this proxy mesh.
        display_mesh: Option<MeshData>,
    },
    Polysurface {
        faces: Vec<ExactFace>,
        /// Optional coarse display proxy mesh attached to the master solid.
        /// Exact integration ignores this proxy mesh.
        display_mesh: Option<MeshData>,
    },
    PolysurfaceFace {
        face: ExactFace,
        /// Optional coarse display proxy mesh attached to the owning solid.
        /// Exact integration ignores this proxy mesh.
        display_mesh: Option<MeshData>,
    },
    Hatch {
        outer: ClosedPlanarCurveSpec,
        holes: Vec<ClosedPlanarCurveSpec>,
    },
    Mesh(MeshData),
}

/// Result of measuring an [`AreaGeometry`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AreaMeasurement {
    pub area: f64,
    pub source_kind: AreaSourceKind,
}

/// Annotation display style controlling render-time formatting via [`crate::unitformat`].
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotationStyle {
    pub name: String,
    pub display_mode: DisplayMode,
    pub precision: i64,
    pub unit_suffix: String,
    pub text_height: f64,
    pub arrow_size: f64,
}

impl Default for AnnotationStyle {
    fn default() -> Self {
        Self {
            name: "Default".to_owned(),
            display_mode: DisplayMode::Decimal,
            precision: 3,
            unit_suffix: String::new(),
            text_height: 2.5,
            arrow_size: 2.5,
        }
    }
}

impl AnnotationStyle {
    /// Validates style fields and verifies compatibility with [`crate::unitformat`].
    pub fn validate(&self) -> Result<(), AreaError> {
        if self.name.trim().is_empty() {
            return Err(AreaError::InvalidStyle);
        }
        if matches!(self.display_mode, DisplayMode::FeetInch) {
            return Err(AreaError::InvalidStyle);
        }
        if !self.text_height.is_finite()
            || self.text_height <= 0.0
            || !self.arrow_size.is_finite()
            || self.arrow_size <= 0.0
        {
            return Err(AreaError::InvalidStyle);
        }
        format_checked(0.0, self.display_mode, self.precision)
            .map_err(|_| AreaError::InvalidStyle)?;
        Ok(())
    }
}

/// Leader or text placement for a `DimArea` annotation.
#[derive(Clone, Debug, PartialEq)]
pub enum DimAreaPlacement {
    Text {
        text_point: Point3,
    },
    Leader {
        arrow_point: Point3,
        leader_points: Vec<Point3>,
    },
}

impl DimAreaPlacement {
    /// Validates placement coordinates and point counts.
    pub fn validate(&self) -> Result<(), AreaError> {
        match self {
            Self::Text { text_point } => {
                if !is_finite_point(*text_point) {
                    return Err(AreaError::InvalidPlacement);
                }
            }
            Self::Leader {
                arrow_point,
                leader_points,
            } => {
                if !is_finite_point(*arrow_point)
                    || leader_points.is_empty()
                    || !leader_points.iter().all(|p| is_finite_point(*p))
                {
                    return Err(AreaError::InvalidPlacement);
                }
            }
        }
        Ok(())
    }
}

/// Live status of an [`AreaField`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldStatus {
    Valid,
    Missing,
    InvalidGeometry,
}

/// Live area annotation field linked to a document object or sub-face.
#[derive(Clone, Debug, PartialEq)]
pub struct AreaField {
    pub target: AreaTargetRef,
    pub style: AnnotationStyle,
    pub placement: DimAreaPlacement,
    pub source_kind: AreaSourceKind,
    /// Exact unrounded area in model-unit squared.
    pub exact_area: Option<f64>,
    pub status: FieldStatus,
}

impl AreaField {
    /// Creates a new live [`AreaField`] from validated target geometry, style, and placement.
    pub fn create(
        target: AreaTargetRef,
        geometry: &AreaGeometry,
        style: AnnotationStyle,
        placement: DimAreaPlacement,
    ) -> Result<Self, AreaError> {
        style.validate()?;
        placement.validate()?;
        let measured = compute_area(geometry)?;
        Ok(Self {
            target,
            style,
            placement,
            source_kind: measured.source_kind,
            exact_area: Some(measured.area),
            status: FieldStatus::Valid,
        })
    }

    /// Recomputes the live field against `lookup`, updating the exact stored area
    /// or transitioning to [`FieldStatus::Missing`] if the target was deleted.
    pub fn recompute<F>(&mut self, mut lookup: F) -> FieldStatus
    where
        F: FnMut(&AreaTargetRef) -> Option<AreaGeometry>,
    {
        let Some(geometry) = lookup(&self.target) else {
            self.exact_area = None;
            self.status = FieldStatus::Missing;
            return self.status;
        };
        match compute_area(&geometry) {
            Ok(measured) => {
                self.source_kind = measured.source_kind;
                self.exact_area = Some(measured.area);
                self.status = FieldStatus::Valid;
            }
            Err(_) => {
                self.exact_area = None;
                self.status = FieldStatus::InvalidGeometry;
            }
        }
        self.status
    }

    /// Formats the area annotation text at render time using [`crate::unitformat`].
    pub fn render_text(&self) -> Result<String, AreaError> {
        match self.status {
            FieldStatus::Missing => Ok(MISSING_FIELD_TEXT.to_owned()),
            FieldStatus::InvalidGeometry => Ok(INVALID_FIELD_TEXT.to_owned()),
            FieldStatus::Valid => {
                let area = self.exact_area.ok_or(AreaError::DegenerateArea)?;
                format_area_text(area, self.source_kind, &self.style)
            }
        }
    }
}

/// Formats an area value at render time via [`crate::unitformat::format_checked`].
///
/// Falls back to bounded scientific notation when a valid finite measurement exceeds
/// `unitformat`'s 28-digit decimal coefficient limit.
pub fn format_area_text(
    area: f64,
    source_kind: AreaSourceKind,
    style: &AnnotationStyle,
) -> Result<String, AreaError> {
    style.validate()?;
    if !area.is_finite() || area <= 0.0 {
        return Err(AreaError::DegenerateArea);
    }
    let formatted = match format_checked(area, style.display_mode, style.precision) {
        Ok(s) => s,
        Err(UnitFormatError::InvalidOperation) => {
            let prec = (style.precision.max(1) as usize).min(12);
            format!("{area:.prec$e}")
        }
        Err(
            UnitFormatError::NanNotConvertible
            | UnitFormatError::PrecisionOutOfRange { .. }
            | UnitFormatError::UnsupportedMode(_),
        ) => return Err(AreaError::FormatFailed),
    };
    let mut out = formatted;
    let suffix = style.unit_suffix.trim();
    if !suffix.is_empty() {
        out.push(' ');
        out.push_str(suffix);
    }
    if source_kind == AreaSourceKind::Mesh {
        out.push_str(" (");
        out.push_str(MESH_AREA_LABEL);
        out.push(')');
    }
    Ok(out)
}

/// Computes the exact area (or explicit mesh area for [`AreaGeometry::Mesh`]) of
/// any supported `DimArea` geometry target.
pub fn compute_area(geometry: &AreaGeometry) -> Result<AreaMeasurement, AreaError> {
    match geometry {
        AreaGeometry::ClosedPlanarCurve(spec) => {
            let (area, _, _) = compute_closed_planar_curve_area_and_plane(spec)?;
            Ok(AreaMeasurement {
                area,
                source_kind: AreaSourceKind::ClosedPlanarCurve,
            })
        }
        AreaGeometry::Surface {
            face,
            display_mesh: _,
        } => {
            let area = compute_exact_face_area(face)?;
            Ok(AreaMeasurement {
                area,
                source_kind: AreaSourceKind::Surface,
            })
        }
        AreaGeometry::Polysurface {
            faces,
            display_mesh: _,
        } => {
            if faces.is_empty() {
                return Err(AreaError::EmptyPolysurface);
            }
            let mut total = 0.0;
            for face in faces {
                total += compute_exact_face_area(face)?;
            }
            if !total.is_finite() || total <= 0.0 {
                return Err(AreaError::DegenerateArea);
            }
            Ok(AreaMeasurement {
                area: total,
                source_kind: AreaSourceKind::Polysurface,
            })
        }
        AreaGeometry::PolysurfaceFace {
            face,
            display_mesh: _,
        } => {
            let area = compute_exact_face_area(face)?;
            Ok(AreaMeasurement {
                area,
                source_kind: AreaSourceKind::PolysurfaceFace,
            })
        }
        AreaGeometry::Hatch { outer, holes } => {
            let area = compute_planar_region_area(outer, holes)?;
            Ok(AreaMeasurement {
                area,
                source_kind: AreaSourceKind::Hatch,
            })
        }
        AreaGeometry::Mesh(mesh) => {
            let area = compute_mesh_area(mesh)?;
            Ok(AreaMeasurement {
                area,
                source_kind: AreaSourceKind::Mesh,
            })
        }
    }
}

/// Computes the triangle surface area of an explicit [`MeshData`] object.
pub fn compute_mesh_area(mesh: &MeshData) -> Result<f64, AreaError> {
    if mesh.triangles.is_empty() || mesh.vertices.len() < 3 {
        return Err(AreaError::InvalidMesh);
    }
    for v in &mesh.vertices {
        if !is_finite_point(*v) {
            return Err(AreaError::NonFiniteInput);
        }
    }
    let mut total = 0.0;
    for &[i0, i1, i2] in &mesh.triangles {
        let p0 = *mesh
            .vertices
            .get(i0 as usize)
            .ok_or(AreaError::InvalidMesh)?;
        let p1 = *mesh
            .vertices
            .get(i1 as usize)
            .ok_or(AreaError::InvalidMesh)?;
        let p2 = *mesh
            .vertices
            .get(i2 as usize)
            .ok_or(AreaError::InvalidMesh)?;
        let e1 = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
        let e2 = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
        total += 0.5 * norm(cross(e1, e2));
    }
    if !total.is_finite() || total <= 0.0 {
        return Err(AreaError::DegenerateArea);
    }
    Ok(total)
}

fn compute_exact_face_area(face: &ExactFace) -> Result<f64, AreaError> {
    match face {
        ExactFace::NurbsSurface {
            surface,
            orientation_reversed,
        } => {
            let rec = surface.to_record();
            let mass =
                integrate_surface(&rec, *orientation_reversed).ok_or(AreaError::InvalidSurface)?;
            if !mass.area.is_finite() || mass.area <= 0.0 {
                return Err(AreaError::DegenerateArea);
            }
            Ok(mass.area)
        }
        ExactFace::EncodedNurbsSurface {
            record,
            orientation_reversed,
        } => {
            let srf = read_surface(record).ok_or(AreaError::UnrecognisedRecord)?;
            if (0..2)
                .any(|d| !(2..=MAX_ORDER).contains(&srf.order[d]) || srf.count[d] < srf.order[d])
            {
                return Err(AreaError::InvalidSurface);
            }
            let total = srf.count[0]
                .checked_mul(srf.count[1])
                .ok_or(AreaError::InvalidSurface)?;
            if total > MAX_SURFACE_CVS {
                return Err(AreaError::InvalidSurface);
            }
            let mass =
                integrate_surface(&srf, *orientation_reversed).ok_or(AreaError::InvalidSurface)?;
            if !mass.area.is_finite() || mass.area <= 0.0 {
                return Err(AreaError::DegenerateArea);
            }
            Ok(mass.area)
        }
        ExactFace::EncodedAnalyticSurface { record } => {
            let analytic = surface_record::read(record).ok_or(AreaError::UnrecognisedRecord)?;
            integrate_analytic_surface(&analytic)
        }
        ExactFace::PlanarTrimmed { outer, holes } => compute_planar_region_area(outer, holes),
    }
}

fn integrate_analytic_surface(analytic: &Analytic) -> Result<f64, AreaError> {
    let u_breaks = analytic
        .span_breaks(0)
        .map_err(|_| AreaError::InvalidSurface)?;
    let v_breaks = analytic
        .span_breaks(1)
        .map_err(|_| AreaError::InvalidSurface)?;
    if u_breaks.len() < 2 || v_breaks.len() < 2 {
        return Err(AreaError::InvalidSurface);
    }
    let lo_rule = gauss_legendre(ANALYTIC_LOW_ORDER);
    let hi_rule = gauss_legendre(ANALYTIC_HIGH_ORDER);
    let mut area = 0.0;
    for u_span in u_breaks.windows(2) {
        for v_span in v_breaks.windows(2) {
            area += integrate_analytic_rect(
                analytic,
                u_span[0],
                u_span[1],
                v_span[0],
                v_span[1],
                (&lo_rule.0, &lo_rule.1),
                (&hi_rule.0, &hi_rule.1),
                0,
            )?;
        }
    }
    if !area.is_finite() || area <= 0.0 {
        return Err(AreaError::DegenerateArea);
    }
    Ok(area)
}

#[allow(clippy::too_many_arguments)]
fn integrate_analytic_rect(
    analytic: &Analytic,
    u0: f64,
    u1: f64,
    v0: f64,
    v1: f64,
    lo_rule: (&[f64], &[f64]),
    hi_rule: (&[f64], &[f64]),
    depth: usize,
) -> Result<f64, AreaError> {
    let lo = quad_analytic_rect(analytic, (u0, u1), (v0, v1), lo_rule.0, lo_rule.1)?;
    let hi = quad_analytic_rect(analytic, (u0, u1), (v0, v1), hi_rule.0, hi_rule.1)?;
    let diff = (hi - lo).abs();
    if depth < ANALYTIC_MAX_SUBDIV_DEPTH && diff > ANALYTIC_SUBDIV_REL_TOL * hi.abs().max(1.0) {
        let um = 0.5 * (u0 + u1);
        let vm = 0.5 * (v0 + v1);
        let mut sum = 0.0;
        for &(ua, ub) in &[(u0, um), (um, u1)] {
            for &(va, vb) in &[(v0, vm), (vm, v1)] {
                sum +=
                    integrate_analytic_rect(analytic, ua, ub, va, vb, lo_rule, hi_rule, depth + 1)?;
            }
        }
        return Ok(sum);
    }
    Ok(hi)
}

fn quad_analytic_rect(
    analytic: &Analytic,
    u_span: (f64, f64),
    v_span: (f64, f64),
    nodes: &[f64],
    weights: &[f64],
) -> Result<f64, AreaError> {
    let (u0, u1) = u_span;
    let (v0, v1) = v_span;
    let hu = 0.5 * (u1 - u0);
    let mu = 0.5 * (u0 + u1);
    let hv = 0.5 * (v1 - v0);
    let mv = 0.5 * (v0 + v1);
    let jac = hu * hv;
    let mut acc = 0.0;
    for (&xu, &wu) in nodes.iter().zip(weights) {
        let u = mu + hu * xu;
        for (&xv, &wv) in nodes.iter().zip(weights) {
            let v = mv + hv * xv;
            let eval = analytic
                .evaluate(u, v, 1, 0)
                .map_err(|_| AreaError::InvalidSurface)?;
            let da = norm(cross(eval[1], eval[2]));
            if !da.is_finite() {
                return Err(AreaError::NonFiniteInput);
            }
            acc += wu * wv * da;
        }
    }
    let area = acc * jac;
    if !area.is_finite() {
        return Err(AreaError::NonFiniteInput);
    }
    Ok(area)
}

fn compute_planar_region_area(
    outer: &ClosedPlanarCurveSpec,
    holes: &[ClosedPlanarCurveSpec],
) -> Result<f64, AreaError> {
    let (outer_area, outer_origin, outer_normal) =
        compute_closed_planar_curve_area_and_plane(outer)?;
    let mut hole_sum = 0.0;
    for hole in holes {
        let (hole_area, hole_origin, hole_normal) =
            compute_closed_planar_curve_area_and_plane(hole)?;
        let local_extent = outer_area.sqrt().max(hole_area.sqrt()).max(1.0);
        if !planes_match(
            outer_origin,
            outer_normal,
            hole_origin,
            hole_normal,
            local_extent,
        ) {
            return Err(AreaError::NonCoplanarHole);
        }
        hole_sum += hole_area;
    }
    let net = outer_area - hole_sum;
    if !net.is_finite() || net <= 0.0 {
        return Err(AreaError::DegenerateArea);
    }
    Ok(net)
}

fn planes_match(o1: Point3, n1: Point3, o2: Point3, n2: Point3, local_extent: f64) -> bool {
    let alignment = dot(n1, n2).abs();
    if !alignment.is_finite() || alignment < 1.0 - 1e-6 {
        return false;
    }
    let delta = [o2[0] - o1[0], o2[1] - o1[1], o2[2] - o1[2]];
    let dist = dot(delta, n1).abs();
    let tol = (1e-7_f64).max(local_extent * 1e-6);
    dist.is_finite() && dist <= tol
}

fn compute_closed_planar_curve_area_and_plane(
    spec: &ClosedPlanarCurveSpec,
) -> Result<(f64, Point3, Point3), AreaError> {
    match spec {
        ClosedPlanarCurveSpec::Nurbs {
            order,
            knots,
            cvs,
            rational,
        } => compute_nurbs_closed_planar_area(*order, knots, cvs, *rational),
        ClosedPlanarCurveSpec::Polyline { points } => {
            if points.len() < 4 {
                return Err(AreaError::CurveNotClosed);
            }
            for p in points {
                if !is_finite_point(*p) {
                    return Err(AreaError::NonFiniteInput);
                }
            }
            let first = points.first().ok_or(AreaError::CurveNotClosed)?;
            let last = points.last().ok_or(AreaError::CurveNotClosed)?;
            if !points_are_coincident(3, false, first, last) {
                return Err(AreaError::CurveNotClosed);
            }
            let ring = points
                .get(..points.len() - 1)
                .ok_or(AreaError::CurveNotClosed)?;
            let (origin, nrm) = newell_plane(ring).ok_or(AreaError::CurveNotPlanar)?;
            let (ex, ey) = plane_basis(nrm).ok_or(AreaError::CurveNotPlanar)?;
            let mut double_area = 0.0;
            for i in 0..ring.len() {
                let p0 = ring.get(i).ok_or(AreaError::CurveNotClosed)?;
                let p1 = ring
                    .get((i + 1) % ring.len())
                    .ok_or(AreaError::CurveNotClosed)?;
                let r0 = [p0[0] - origin[0], p0[1] - origin[1], p0[2] - origin[2]];
                let r1 = [p1[0] - origin[0], p1[1] - origin[1], p1[2] - origin[2]];
                let (x0, y0) = (dot(r0, ex), dot(r0, ey));
                let (x1, y1) = (dot(r1, ex), dot(r1, ey));
                double_area += x0 * y1 - x1 * y0;
            }
            let area = 0.5 * double_area.abs();
            if !area.is_finite() || area <= 0.0 {
                return Err(AreaError::DegenerateArea);
            }
            Ok((area, origin, nrm))
        }
        ClosedPlanarCurveSpec::EncodedRecord {
            shape,
            nurbs_record,
        } => record_planar_area_and_plane(shape, nurbs_record).map_err(|err| match err {
            PlanarCurveAreaError::Unrecognised => AreaError::UnrecognisedRecord,
            PlanarCurveAreaError::OpenCurve => AreaError::CurveNotClosed,
            PlanarCurveAreaError::NoPlanarRegion => AreaError::CurveNotPlanar,
        }),
        ClosedPlanarCurveSpec::AnalyticCircle {
            center,
            normal,
            radius,
        } => {
            let circle = ClosedPlanarCurveSpec::rational_circle(*center, *normal, *radius)?;
            compute_closed_planar_curve_area_and_plane(&circle)
        }
    }
}

fn compute_nurbs_closed_planar_area(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
) -> Result<(f64, Point3, Point3), AreaError> {
    if !(2..=MAX_ORDER).contains(&order) || !cvs.len().is_multiple_of(4) {
        return Err(AreaError::UnrecognisedRecord);
    }
    if !knots.iter().chain(cvs).all(|v| v.is_finite()) {
        return Err(AreaError::NonFiniteInput);
    }
    let cv_count = cvs.len() / 4;
    if !knot_vector_is_valid(order, cv_count, knots) {
        return Err(AreaError::UnrecognisedRecord);
    }
    let curve = Nurbs::new(order, knots, cvs, rational).ok_or(AreaError::UnrecognisedRecord)?;
    let closed = is_closed(&curve, cvs, rational).map_err(|_| AreaError::CurveNotClosed)?;
    if !closed {
        return Err(AreaError::CurveNotClosed);
    }
    nurbs_planar_area_and_plane(&curve).map_err(|err| match err {
        PlanarCurveAreaError::Unrecognised => AreaError::UnrecognisedRecord,
        PlanarCurveAreaError::OpenCurve => AreaError::CurveNotClosed,
        PlanarCurveAreaError::NoPlanarRegion => AreaError::CurveNotPlanar,
    })
}

fn is_finite_point(p: Point3) -> bool {
    p.iter().all(|v| v.is_finite())
}

fn dot(a: Point3, b: Point3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Point3, b: Point3) -> Point3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm(a: Point3) -> f64 {
    let m = a[0].abs().max(a[1].abs()).max(a[2].abs());
    if !m.is_finite() || m == 0.0 {
        return m;
    }
    let sx = a[0] / m;
    let sy = a[1] / m;
    let sz = a[2] / m;
    m * (sx * sx + sy * sy + sz * sz).sqrt()
}

fn plane_basis(unit_normal: Point3) -> Option<(Point3, Point3)> {
    let seed = if unit_normal[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let ex_raw = cross(seed, unit_normal);
    let ex_len = norm(ex_raw);
    if !ex_len.is_finite() || ex_len <= 1e-12 {
        return None;
    }
    let ex = [ex_raw[0] / ex_len, ex_raw[1] / ex_len, ex_raw[2] / ex_len];
    let ey = cross(unit_normal, ex);
    Some((ex, ey))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detmath::DetMath;
    use std::f64::consts::PI;

    fn target(id: u8) -> AreaTargetRef {
        AreaTargetRef {
            object_id: [id; 16],
            revision: 1,
            component: None,
        }
    }

    fn box_faces(dx: f64, dy: f64, dz: f64) -> Vec<ExactFace> {
        let mut out = Vec::with_capacity(6);
        let quads = [
            (
                [0.0, 0.0, 0.0],
                [0.0, dy, 0.0],
                [dx, 0.0, 0.0],
                [dx, dy, 0.0],
            ),
            ([0.0, 0.0, dz], [dx, 0.0, dz], [0.0, dy, dz], [dx, dy, dz]),
            (
                [0.0, 0.0, 0.0],
                [dx, 0.0, 0.0],
                [0.0, 0.0, dz],
                [dx, 0.0, dz],
            ),
            ([0.0, dy, 0.0], [0.0, dy, dz], [dx, dy, 0.0], [dx, dy, dz]),
            (
                [0.0, 0.0, 0.0],
                [0.0, 0.0, dz],
                [0.0, dy, 0.0],
                [0.0, dy, dz],
            ),
            ([dx, 0.0, 0.0], [dx, dy, 0.0], [dx, 0.0, dz], [dx, dy, dz]),
        ];
        for (p00, p10, p01, p11) in quads {
            out.push(ExactFace::NurbsSurface {
                surface: SurfaceRecordData::bilinear_quad(p00, p10, p01, p11),
                orientation_reversed: false,
            });
        }
        out
    }

    fn faceted_cylinder_mesh(radius: f64, height: f64, segments: usize) -> MeshData {
        let mut vertices = Vec::with_capacity(segments * 2 + 2);
        vertices.push([0.0, 0.0, 0.0]);
        vertices.push([0.0, 0.0, height]);
        for i in 0..segments {
            let theta = 2.0 * PI * (i as f64) / (segments as f64);
            let x = radius * theta.dcos();
            let y = radius * theta.dsin();
            vertices.push([x, y, 0.0]);
            vertices.push([x, y, height]);
        }
        let mut triangles = Vec::with_capacity(segments * 4);
        for i in 0..segments {
            let next = (i + 1) % segments;
            let b0 = (2 + 2 * i) as u32;
            let t0 = (3 + 2 * i) as u32;
            let b1 = (2 + 2 * next) as u32;
            let t1 = (3 + 2 * next) as u32;
            triangles.push([0, b1, b0]);
            triangles.push([1, t0, t1]);
            triangles.push([b0, b1, t1]);
            triangles.push([b0, t1, t0]);
        }
        MeshData {
            vertices,
            triangles,
        }
    }

    fn exact_cylinder_polysurface(radius: f64, height: f64, proxy_segments: usize) -> AreaGeometry {
        let wall = SurfaceRecordData::rational_cylinder_wall(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            radius,
            height,
        )
        .unwrap();
        let bottom_cap =
            ClosedPlanarCurveSpec::rational_circle([0.0, 0.0, 0.0], [0.0, 0.0, -1.0], radius)
                .unwrap();
        let top_cap =
            ClosedPlanarCurveSpec::rational_circle([0.0, 0.0, height], [0.0, 0.0, 1.0], radius)
                .unwrap();
        AreaGeometry::Polysurface {
            faces: vec![
                ExactFace::NurbsSurface {
                    surface: wall,
                    orientation_reversed: false,
                },
                ExactFace::PlanarTrimmed {
                    outer: bottom_cap,
                    holes: Vec::new(),
                },
                ExactFace::PlanarTrimmed {
                    outer: top_cap,
                    holes: Vec::new(),
                },
            ],
            display_mesh: Some(faceted_cylinder_mesh(radius, height, proxy_segments)),
        }
    }

    #[test]
    fn exact_rational_circle_r2_gives_4_pi() {
        let circle =
            ClosedPlanarCurveSpec::rational_circle([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 2.0).unwrap();
        let res = compute_area(&AreaGeometry::ClosedPlanarCurve(circle)).unwrap();
        assert_eq!(res.source_kind, AreaSourceKind::ClosedPlanarCurve);
        let want = 4.0 * PI;
        let rel = (res.area - want).abs() / want;
        assert!(rel <= 1e-9, "got {}, want {want}, rel {rel}", res.area);
    }

    #[test]
    fn exact_box_10x20x30_gives_2200() {
        let geom = AreaGeometry::Polysurface {
            faces: box_faces(10.0, 20.0, 30.0),
            display_mesh: None,
        };
        let res = compute_area(&geom).unwrap();
        assert_eq!(res.source_kind, AreaSourceKind::Polysurface);
        assert!(
            (res.area - 2200.0).abs() <= 1e-12,
            "got {}, want 2200.0",
            res.area
        );
    }

    #[test]
    fn exact_cylinder_r1_h2_ignores_coarse_display_mesh_and_gives_6_pi() {
        let geom = exact_cylinder_polysurface(1.0, 2.0, 12);
        let res = compute_area(&geom).unwrap();
        assert_eq!(res.source_kind, AreaSourceKind::Polysurface);
        let want = 6.0 * PI;
        let rel = (res.area - want).abs() / want;
        assert!(rel <= 1e-9, "got {}, want {want}, rel {rel}", res.area);
    }

    #[test]
    fn polysurface_face_ignores_display_mesh_and_gives_exact_face_area() {
        let wall =
            SurfaceRecordData::rational_cylinder_wall([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 1.0, 2.0)
                .unwrap();
        let geom = AreaGeometry::PolysurfaceFace {
            face: ExactFace::NurbsSurface {
                surface: wall,
                orientation_reversed: false,
            },
            display_mesh: Some(faceted_cylinder_mesh(1.0, 2.0, 8)),
        };
        let res = compute_area(&geom).unwrap();
        assert_eq!(res.source_kind, AreaSourceKind::PolysurfaceFace);
        let want = 4.0 * PI;
        let rel = (res.area - want).abs() / want;
        assert!(rel <= 1e-9, "got {}, want {want}, rel {rel}", res.area);
    }

    #[test]
    fn hatch_subtracts_coplanar_holes_and_rejects_non_coplanar_holes() {
        let outer = ClosedPlanarCurveSpec::Polyline {
            points: vec![
                [0.0, 0.0, 1.0],
                [10.0, 0.0, 1.0],
                [10.0, 5.0, 1.0],
                [0.0, 5.0, 1.0],
                [0.0, 0.0, 1.0],
            ],
        };
        let hole =
            ClosedPlanarCurveSpec::rational_circle([5.0, 2.5, 1.0], [0.0, 0.0, 1.0], 1.0).unwrap();
        let hatch = AreaGeometry::Hatch {
            outer: outer.clone(),
            holes: vec![hole],
        };
        let res = compute_area(&hatch).unwrap();
        assert_eq!(res.source_kind, AreaSourceKind::Hatch);
        let want = 50.0 - PI;
        let rel = (res.area - want).abs() / want;
        assert!(rel <= 1e-9, "got {}, want {want}, rel {rel}", res.area);

        let off_plane_hole = ClosedPlanarCurveSpec::Polyline {
            points: vec![
                [1.0, 1.0, 3.0],
                [2.0, 1.0, 3.0],
                [2.0, 2.0, 3.0],
                [1.0, 2.0, 3.0],
                [1.0, 1.0, 3.0],
            ],
        };
        let bad_hatch = AreaGeometry::Hatch {
            outer,
            holes: vec![off_plane_hole],
        };
        assert_eq!(compute_area(&bad_hatch), Err(AreaError::NonCoplanarHole));
    }

    #[test]
    fn open_and_non_planar_curves_are_refused() {
        let open_poly = AreaGeometry::ClosedPlanarCurve(ClosedPlanarCurveSpec::Polyline {
            points: vec![
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [2.0, 2.0, 0.0],
                [0.0, 2.0, 0.0],
            ],
        });
        assert_eq!(compute_area(&open_poly), Err(AreaError::CurveNotClosed));

        let open_nurbs = AreaGeometry::ClosedPlanarCurve(ClosedPlanarCurveSpec::Nurbs {
            order: 2,
            knots: vec![0.0, 1.0, 2.0],
            cvs: vec![0.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0, 2.0, 2.0, 0.0, 1.0],
            rational: false,
        });
        assert_eq!(compute_area(&open_nurbs), Err(AreaError::CurveNotClosed));

        let non_planar = AreaGeometry::ClosedPlanarCurve(ClosedPlanarCurveSpec::Polyline {
            points: vec![
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [2.0, 2.0, 1.0],
                [0.0, 2.0, 0.0],
                [0.0, 0.0, 0.0],
            ],
        });
        assert_eq!(compute_area(&non_planar), Err(AreaError::CurveNotPlanar));
    }

    #[test]
    fn mesh_is_allowed_and_explicitly_labelled_as_mesh_area() {
        let mesh = AreaGeometry::Mesh(MeshData {
            vertices: vec![
                [0.0, 0.0, 0.0],
                [3.0, 0.0, 0.0],
                [3.0, 4.0, 0.0],
                [0.0, 4.0, 0.0],
            ],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
        });
        let field = AreaField::create(
            target(1),
            &mesh,
            AnnotationStyle {
                precision: 2,
                unit_suffix: "mm^2".to_owned(),
                ..AnnotationStyle::default()
            },
            DimAreaPlacement::Text {
                text_point: [1.0, 1.0, 0.0],
            },
        )
        .unwrap();
        assert_eq!(field.source_kind, AreaSourceKind::Mesh);
        assert!((field.exact_area.unwrap() - 12.0).abs() <= 1e-12);
        assert_eq!(field.render_text().unwrap(), "12.00 mm^2 (mesh area)");
    }

    #[test]
    fn live_field_stores_unrounded_area_recomputes_on_edit_and_marks_missing_on_delete() {
        let circle_r2 = AreaGeometry::ClosedPlanarCurve(
            ClosedPlanarCurveSpec::rational_circle([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 2.0).unwrap(),
        );
        let style = AnnotationStyle {
            precision: 2,
            ..AnnotationStyle::default()
        };
        let mut field = AreaField::create(
            target(9),
            &circle_r2,
            style,
            DimAreaPlacement::Leader {
                arrow_point: [2.0, 0.0, 0.0],
                leader_points: vec![[4.0, 3.0, 0.0], [6.0, 3.0, 0.0]],
            },
        )
        .unwrap();
        assert!((field.exact_area.unwrap() - 4.0 * PI).abs() <= 1e-9);
        assert_eq!(field.render_text().unwrap(), "12.57");

        // Edit target to r = 3 -> 9 * pi
        let circle_r3 = AreaGeometry::ClosedPlanarCurve(
            ClosedPlanarCurveSpec::rational_circle([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 3.0).unwrap(),
        );
        let status = field.recompute(|_| Some(circle_r3.clone()));
        assert_eq!(status, FieldStatus::Valid);
        assert!((field.exact_area.unwrap() - 9.0 * PI).abs() <= 1e-9);
        assert_eq!(field.render_text().unwrap(), "28.27");

        // Delete target -> Missing marker
        let status = field.recompute(|_| None);
        assert_eq!(status, FieldStatus::Missing);
        assert!(field.exact_area.is_none());
        assert_eq!(field.render_text().unwrap(), MISSING_FIELD_TEXT);
    }

    #[test]
    fn huge_areas_and_large_meshes_render_and_reject_feet_inch() {
        // Reject FeetInch for area styles
        let bad_style = AnnotationStyle {
            display_mode: DisplayMode::FeetInch,
            precision: 4,
            ..AnnotationStyle::default()
        };
        assert_eq!(bad_style.validate(), Err(AreaError::InvalidStyle));

        // 1e13 x 1e13 square mesh -> ~1e26 area renders cleanly without FormatFailed
        let huge_mesh = AreaGeometry::Mesh(MeshData {
            vertices: vec![
                [0.0, 0.0, 0.0],
                [1e13, 0.0, 0.0],
                [1e13, 1e13, 0.0],
                [0.0, 1e13, 0.0],
            ],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
        });
        let mut field = AreaField::create(
            target(2),
            &AreaGeometry::Mesh(MeshData {
                vertices: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                triangles: vec![[0, 1, 2]],
            }),
            AnnotationStyle::default(),
            DimAreaPlacement::Text {
                text_point: [0.0, 0.0, 0.0],
            },
        )
        .unwrap();
        assert_eq!(
            field.recompute(|_| Some(huge_mesh.clone())),
            FieldStatus::Valid
        );
        let rendered = field.render_text().unwrap();
        assert!(rendered.ends_with("(mesh area)"), "got {rendered}");

        // Triangle with 1e80 perpendicular legs -> 5e159 area without norm overflow
        let big_tri = AreaGeometry::Mesh(MeshData {
            vertices: vec![[0.0, 0.0, 0.0], [1e80, 0.0, 0.0], [0.0, 1e80, 0.0]],
            triangles: vec![[0, 1, 2]],
        });
        let res = compute_area(&big_tri).unwrap();
        assert!((res.area - 5e159).abs() / 5e159 <= 1e-12);
    }

    #[test]
    fn dense_collinear_polyline_and_nurbs_span_planarity_and_translation_invariance() {
        // 127 collinear base points + 1 apex + closing point
        let mut pts = Vec::with_capacity(129);
        for i in 0..127 {
            pts.push([i as f64, 0.0, 0.0]);
        }
        pts.push([63.0, 4.0, 0.0]);
        pts.push([0.0, 0.0, 0.0]);
        let tri = AreaGeometry::ClosedPlanarCurve(ClosedPlanarCurveSpec::Polyline { points: pts });
        let tri_area = compute_area(&tri).unwrap();
        assert!((tri_area.area - 0.5 * 126.0 * 4.0).abs() <= 1e-10);

        // Degree-1 NURBS leaving XY plane between t=0.10 and t=0.102
        let spiked = AreaGeometry::ClosedPlanarCurve(ClosedPlanarCurveSpec::Nurbs {
            order: 2,
            knots: vec![0.0, 0.10, 0.101, 0.102, 0.25, 0.5, 0.75, 1.0],
            cvs: vec![
                0.0, 0.0, 0.0, 1.0, 0.4, 0.0, 0.0, 1.0, 0.45, 0.0, 0.5, 1.0, 0.5, 0.0, 0.0, 1.0,
                1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0,
            ],
            rational: false,
        });
        assert_eq!(compute_area(&spiked), Err(AreaError::CurveNotPlanar));

        let flattened = AreaGeometry::ClosedPlanarCurve(ClosedPlanarCurveSpec::Nurbs {
            order: 2,
            knots: vec![0.0, 0.10, 0.101, 0.102, 0.25, 0.5, 0.75, 1.0],
            cvs: vec![
                0.0, 0.0, 0.0, 1.0, 0.4, 0.0, 0.0, 1.0, 0.45, 0.0, 0.0, 1.0, 0.5, 0.0, 0.0, 1.0,
                1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0,
            ],
            rational: false,
        });
        assert!((compute_area(&flattened).unwrap().area - 1.0).abs() <= 1e-12);

        // Translation by 1e8 along X preserves hatch coplanarity and non-coplanarity
        let dx = 1e8;
        let outer = ClosedPlanarCurveSpec::Polyline {
            points: vec![
                [dx, 0.0, 0.0],
                [dx + 10.0, 0.0, 0.0],
                [dx + 10.0, 10.0, 0.0],
                [dx, 10.0, 0.0],
                [dx, 0.0, 0.0],
            ],
        };
        let coplanar_hole = ClosedPlanarCurveSpec::Polyline {
            points: vec![
                [dx + 2.0, 2.0, 0.0],
                [dx + 4.0, 2.0, 0.0],
                [dx + 4.0, 4.0, 0.0],
                [dx + 2.0, 4.0, 0.0],
                [dx + 2.0, 2.0, 0.0],
            ],
        };
        let off_plane_hole = ClosedPlanarCurveSpec::Polyline {
            points: vec![
                [dx + 2.0, 2.0, 2.0],
                [dx + 4.0, 2.0, 2.0],
                [dx + 4.0, 4.0, 2.0],
                [dx + 2.0, 4.0, 2.0],
                [dx + 2.0, 2.0, 2.0],
            ],
        };
        assert!(
            (compute_area(&AreaGeometry::Hatch {
                outer: outer.clone(),
                holes: vec![coplanar_hole],
            })
            .unwrap()
            .area
                - 96.0)
                .abs()
                <= 1e-9
        );
        assert_eq!(
            compute_area(&AreaGeometry::Hatch {
                outer,
                holes: vec![off_plane_hole],
            }),
            Err(AreaError::NonCoplanarHole)
        );
    }

    #[test]
    fn surviving_object_across_revision_resolves_by_stable_identity() {
        let mut field = AreaField::create(
            AreaTargetRef {
                object_id: [42; 16],
                revision: 12,
                component: None,
            },
            &AreaGeometry::ClosedPlanarCurve(
                ClosedPlanarCurveSpec::rational_circle([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 1.0)
                    .unwrap(),
            ),
            AnnotationStyle {
                precision: 2,
                ..AnnotationStyle::default()
            },
            DimAreaPlacement::Text {
                text_point: [0.0, 0.0, 0.0],
            },
        )
        .unwrap();
        // Lookup resolves by stable object_id even when stored revision was 12 and live doc is 13
        let status = field.recompute(|t| {
            if t.object_id == [42; 16] {
                Some(AreaGeometry::ClosedPlanarCurve(
                    ClosedPlanarCurveSpec::rational_circle([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 2.0)
                        .unwrap(),
                ))
            } else {
                None
            }
        });
        assert_eq!(status, FieldStatus::Valid);
        assert!((field.exact_area.unwrap() - 4.0 * PI).abs() <= 1e-9);
    }

    #[test]
    fn encoded_analytic_plane_surface_and_encoded_nurbs_curve_record_compute_exact_area() {
        // 1. Encoded ON_PlaneSurface (7.0 x 5.0 rectangle -> exact area 35.0)
        let mut plane_body = vec![0x11u8];
        let vals: [f64; 24] = [
            0.0, 0.0, 0.0, // origin
            1.0, 0.0, 0.0, // xaxis
            0.0, 1.0, 0.0, // yaxis
            0.0, 0.0, 1.0, // zaxis
            0.0, 0.0, 1.0, 0.0, // plane equation
            0.0, 2.0, // u domain
            0.0, 3.0, // v domain
            -1.0, 6.0, // u extents (width = 7.0)
            1.0, 6.0, // v extents (height = 5.0)
        ];
        for v in vals {
            plane_body.extend_from_slice(&v.to_le_bytes());
        }
        let crc = crate::nurbs_record::crc32(&plane_body);
        plane_body.extend_from_slice(&crc.to_le_bytes());
        let encoded_plane =
            crate::nurbs_record::framed(&crate::surface_record::PLANE_SURFACE_UUID, &plane_body);
        let plane_res = compute_area(&AreaGeometry::Surface {
            face: ExactFace::EncodedAnalyticSurface {
                record: encoded_plane,
            },
            display_mesh: None,
        })
        .unwrap();
        assert_eq!(plane_res.source_kind, AreaSourceKind::Surface);
        assert!((plane_res.area - 35.0).abs() <= 1e-12);

        // 2. Encoded ON_NurbsCurve record (4.0 x 3.0 rectangle -> exact area 12.0)
        let pts = [
            [0.0, 0.0, 1.0],
            [4.0, 0.0, 1.0],
            [4.0, 3.0, 1.0],
            [0.0, 3.0, 1.0],
            [0.0, 0.0, 1.0],
        ];
        let nurbs_rec = crate::nurbs_record::nurbs_record(2, &[0.0, 1.0, 2.0, 3.0, 4.0], &pts);
        let crv_res = compute_area(&AreaGeometry::ClosedPlanarCurve(
            ClosedPlanarCurveSpec::EncodedRecord {
                shape: Vec::new(),
                nurbs_record: nurbs_rec,
            },
        ))
        .unwrap();
        assert_eq!(crv_res.source_kind, AreaSourceKind::ClosedPlanarCurve);
        assert!((crv_res.area - 12.0).abs() <= 1e-12);
    }
}
