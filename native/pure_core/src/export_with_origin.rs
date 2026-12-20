//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure-Rust exact rigid frame transform, master/recipe/display coherence,
//! and interchange encoding/verification for `ExportWithOrigin` (#968).
//!
//! Computes the inverse CPlane frame transform centered at `base_point`:
//! `p' = R^T * (p - base_point)` where the columns of `R` are the orthonormal,
//! right-handed CPlane axes `[x_hat, y_hat, z_hat]`.
//!
//! All geometry representations (exact analytic master, parametric build recipe,
//! and viewport display proxy) are transformed coherently from a read-only
//! snapshot of the source objects without mutating live document objects.
//! STEP AP214/AP203 export reads exclusively from the transformed exact
//! analytic master and refuses mesh-only objects.

use crate::detmath::DetMath;
use crate::obj::format_9g;
use std::collections::HashMap;
use std::fmt::Write as _;

/// Minimum vector length accepted as non-degenerate.
pub const NORM_EPS: f64 = 1.0e-9;
/// Orthogonality tolerance for CPlane basis vectors.
pub const ORTHO_TOL: f64 = 1.0e-6;
/// Determinant tolerance around `+1.0` for proper right-handed frames.
pub const DET_TOL: f64 = 1.0e-6;
/// Default mesh tessellation chord tolerance for STL/OBJ export.
pub const DEFAULT_MESH_TOLERANCE: f64 = 0.01;
/// Default mesh tessellation angle in degrees for STL/OBJ export.
pub const DEFAULT_MESH_ANGLE_DEG: f64 = 15.0;
/// Maximum number of objects admitted in one export snapshot.
pub const MAX_EXPORT_OBJECTS: usize = 65_536;
/// Maximum UTF-8 byte length for a file path.
pub const MAX_PATH_BYTES: usize = 4_096;

/// 3D point in model units.
pub type Point3 = [f64; 3];
/// 3D vector in model units.
pub type Vec3 = [f64; 3];
/// Row-major 4x4 affine matrix (`[row0(4), row1(4), row2(4), 0, 0, 0, 1]`).
pub type Mat4 = [f64; 16];

/// Structured error returned by `ExportWithOrigin` pure-core functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportError {
    NonFinite,
    DegenerateCPlane,
    NonOrthogonalCPlane,
    LeftHandedCPlane,
    EmptySelection,
    InvalidFilePath,
    UnsupportedExtension,
    InvalidOptions,
    InvalidGeometry,
    NonAnalyticMasterForStep,
    MasterRecipeMismatch,
    LimitExceeded,
    StepParseError,
}

/// Construction-plane orientation supplied by the active viewport/document.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CPlaneOrientation {
    pub origin: Point3,
    pub x_axis: Vec3,
    pub y_axis: Vec3,
    pub z_axis: Vec3,
}

impl CPlaneOrientation {
    /// World XY construction plane.
    pub const WORLD_TOP: Self = Self {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };

    /// True when every coordinate of the CPlane frame is finite.
    pub fn is_finite(&self) -> bool {
        finite3(self.origin) && finite3(self.x_axis) && finite3(self.y_axis) && finite3(self.z_axis)
    }
}

/// Validated right-handed rigid transform mapping world coordinates into the
/// CPlane-oriented coordinate frame centered at `base_point`:
/// `p' = R^T * (p - base_point)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OriginFrameTransform {
    pub base_point: Point3,
    pub x_axis: Vec3,
    pub y_axis: Vec3,
    pub z_axis: Vec3,
    pub matrix: Mat4,
}

impl OriginFrameTransform {
    /// Validate `base_point` and `cplane` and build the exact inverse rigid transform.
    pub fn build(base_point: Point3, cplane: CPlaneOrientation) -> Result<Self, ExportError> {
        if !finite3(base_point) || !cplane.is_finite() {
            return Err(ExportError::NonFinite);
        }

        let x_raw = normalize_checked(cplane.x_axis).ok_or(ExportError::DegenerateCPlane)?;
        let y_raw = normalize_checked(cplane.y_axis).ok_or(ExportError::DegenerateCPlane)?;
        let z_raw = normalize_checked(cplane.z_axis).ok_or(ExportError::DegenerateCPlane)?;

        let xy = dot3(x_raw, y_raw);
        let xz = dot3(x_raw, z_raw);
        let yz = dot3(y_raw, z_raw);
        if !xy.is_finite() || !xz.is_finite() || !yz.is_finite() {
            return Err(ExportError::NonFinite);
        }
        if xy.abs() > ORTHO_TOL || xz.abs() > ORTHO_TOL || yz.abs() > ORTHO_TOL {
            return Err(ExportError::NonOrthogonalCPlane);
        }

        let det_raw = dot3(cross3(x_raw, y_raw), z_raw);
        if !det_raw.is_finite() {
            return Err(ExportError::NonFinite);
        }
        if det_raw < 0.0 {
            return Err(ExportError::LeftHandedCPlane);
        }
        if (det_raw - 1.0).abs() > DET_TOL {
            return Err(ExportError::NonOrthogonalCPlane);
        }

        // Re-orthonormalize strictly so R^T * R = I and det(R) = +1 to machine precision.
        let x_hat = x_raw;
        let z_hat = normalize_checked(cross3(x_hat, y_raw)).ok_or(ExportError::DegenerateCPlane)?;
        let y_hat = normalize_checked(cross3(z_hat, x_hat)).ok_or(ExportError::DegenerateCPlane)?;

        let tx = -dot3(x_hat, base_point);
        let ty = -dot3(y_hat, base_point);
        let tz = -dot3(z_hat, base_point);
        if !tx.is_finite() || !ty.is_finite() || !tz.is_finite() {
            return Err(ExportError::NonFinite);
        }

        let matrix = [
            x_hat[0], x_hat[1], x_hat[2], tx, //
            y_hat[0], y_hat[1], y_hat[2], ty, //
            z_hat[0], z_hat[1], z_hat[2], tz, //
            0.0, 0.0, 0.0, 1.0,
        ];
        if !matrix.iter().all(|v| v.is_finite()) {
            return Err(ExportError::NonFinite);
        }

        let xform = Self {
            base_point,
            x_axis: x_hat,
            y_axis: y_hat,
            z_axis: z_hat,
            matrix,
        };
        if !xform.verify_orthonormal_right_handed(1.0e-12) {
            return Err(ExportError::NonOrthogonalCPlane);
        }
        Ok(xform)
    }

    /// Transform a 3D point: `p' = R^T * (p - base_point)`.
    pub fn transform_point(&self, p: Point3) -> Result<Point3, ExportError> {
        if !finite3(p) {
            return Err(ExportError::NonFinite);
        }
        let d = [
            p[0] - self.base_point[0],
            p[1] - self.base_point[1],
            p[2] - self.base_point[2],
        ];
        let out = [
            dot3(self.x_axis, d),
            dot3(self.y_axis, d),
            dot3(self.z_axis, d),
        ];
        if !finite3(out) {
            return Err(ExportError::NonFinite);
        }
        Ok(out)
    }

    /// Transform a 3D direction/axis vector: `v' = R^T * v`.
    pub fn transform_vector(&self, v: Vec3) -> Result<Vec3, ExportError> {
        if !finite3(v) {
            return Err(ExportError::NonFinite);
        }
        let out = [
            dot3(self.x_axis, v),
            dot3(self.y_axis, v),
            dot3(self.z_axis, v),
        ];
        if !finite3(out) {
            return Err(ExportError::NonFinite);
        }
        Ok(out)
    }

    /// Transform an analytic coordinate frame rigidly.
    pub fn transform_frame(&self, frame: &AnalyticFrame) -> Result<AnalyticFrame, ExportError> {
        frame.validate_orthonormal()?;
        let origin = self.transform_point(frame.origin)?;
        let x_axis = self.transform_vector(frame.x_axis)?;
        let y_axis = self.transform_vector(frame.y_axis)?;
        let z_axis = self.transform_vector(frame.z_axis)?;
        let transformed = AnalyticFrame {
            origin,
            x_axis,
            y_axis,
            z_axis,
        };
        transformed.validate_orthonormal()?;
        Ok(transformed)
    }

    /// Verify `R^T * R = I` and `det(R) = +1` within `tol`.
    pub fn verify_orthonormal_right_handed(&self, tol: f64) -> bool {
        let cols = [self.x_axis, self.y_axis, self.z_axis];
        for (i, ci) in cols.iter().enumerate() {
            for (j, cj) in cols.iter().enumerate() {
                let target = if i == j { 1.0 } else { 0.0 };
                let val = dot3(*ci, *cj);
                if !val.is_finite() || (val - target).abs() > tol {
                    return false;
                }
            }
        }
        let det = dot3(cross3(self.x_axis, self.y_axis), self.z_axis);
        det.is_finite() && (det - 1.0).abs() <= tol
    }
}

/// Supported export file formats for `ExportWithOrigin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Step,
    OpenNurbs3dm,
    Iges,
    Obj,
    Stl,
}

impl ExportFormat {
    /// Resolve export format from a file path extension.
    pub fn from_extension(path: &str) -> Result<Self, ExportError> {
        let trimmed = validate_file_path_str(path)?;
        let (_, ext) = trimmed
            .rsplit_once('.')
            .ok_or(ExportError::UnsupportedExtension)?;
        if ext.eq_ignore_ascii_case("step") || ext.eq_ignore_ascii_case("stp") {
            Ok(Self::Step)
        } else if ext.eq_ignore_ascii_case("3dm") {
            Ok(Self::OpenNurbs3dm)
        } else if ext.eq_ignore_ascii_case("igs") || ext.eq_ignore_ascii_case("iges") {
            Ok(Self::Iges)
        } else if ext.eq_ignore_ascii_case("obj") {
            Ok(Self::Obj)
        } else if ext.eq_ignore_ascii_case("stl") {
            Ok(Self::Stl)
        } else {
            Err(ExportError::UnsupportedExtension)
        }
    }

    /// Canonical format label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Step => "STEP",
            Self::OpenNurbs3dm => "3DM",
            Self::Iges => "IGES",
            Self::Obj => "OBJ",
            Self::Stl => "STL",
        }
    }
}

/// STEP application protocol schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepSchema {
    Ap214,
    Ap203,
}

/// Document length unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelUnit {
    Millimeters,
    Centimeters,
    Meters,
    Inches,
    Feet,
}

impl ModelUnit {
    /// Canonical STEP length unit token.
    pub const fn step_unit_token(self) -> &'static str {
        match self {
            Self::Millimeters => "MM",
            Self::Centimeters => "CM",
            Self::Meters => "M",
            Self::Inches => "INCH",
            Self::Feet => "FT",
        }
    }

    /// IGES global section unit flag (`1=INCH, 2=MM, 4=FT, 6=M, 10=CM`).
    pub const fn iges_unit_flag(self) -> u32 {
        match self {
            Self::Inches => 1,
            Self::Millimeters => 2,
            Self::Feet => 4,
            Self::Meters => 6,
            Self::Centimeters => 10,
        }
    }
}

/// Persistent export options for `ExportWithOrigin`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExportOptions {
    pub format: ExportFormat,
    pub step_schema: StepSchema,
    pub unit: ModelUnit,
    pub mesh_tolerance: f64,
    pub mesh_angle_deg: f64,
    pub binary_stl: bool,
    pub save_small: bool,
    pub save_textures: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            format: ExportFormat::Step,
            step_schema: StepSchema::Ap214,
            unit: ModelUnit::Millimeters,
            mesh_tolerance: DEFAULT_MESH_TOLERANCE,
            mesh_angle_deg: DEFAULT_MESH_ANGLE_DEG,
            binary_stl: true,
            save_small: false,
            save_textures: false,
        }
    }
}

impl ExportOptions {
    /// Validate option bounds without panicking.
    pub fn validate(&self) -> Result<(), ExportError> {
        if !self.mesh_tolerance.is_finite()
            || self.mesh_tolerance <= 0.0
            || !self.mesh_angle_deg.is_finite()
            || self.mesh_angle_deg <= 0.0
            || self.mesh_angle_deg >= 180.0
        {
            return Err(ExportError::InvalidOptions);
        }
        Ok(())
    }
}

/// Right-handed orthonormal coordinate frame of an analytic solid or primitive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalyticFrame {
    pub origin: Point3,
    pub x_axis: Vec3,
    pub y_axis: Vec3,
    pub z_axis: Vec3,
}

impl AnalyticFrame {
    /// World XY frame at `[0, 0, 0]`.
    pub const WORLD_TOP: Self = Self {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };

    /// World-aligned frame at `origin`.
    pub const fn at(origin: Point3) -> Self {
        Self {
            origin,
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        }
    }

    /// Build a validated frame from `origin`, `x_axis`, `y_axis`.
    pub fn from_xy(origin: Point3, x_axis: Vec3, y_axis: Vec3) -> Result<Self, ExportError> {
        if !finite3(origin) || !finite3(x_axis) || !finite3(y_axis) {
            return Err(ExportError::NonFinite);
        }
        let x = normalize_checked(x_axis).ok_or(ExportError::InvalidGeometry)?;
        let y = normalize_checked(y_axis).ok_or(ExportError::InvalidGeometry)?;
        if dot3(x, y).abs() > ORTHO_TOL {
            return Err(ExportError::InvalidGeometry);
        }
        let z = normalize_checked(cross3(x, y)).ok_or(ExportError::InvalidGeometry)?;
        let y_ortho = normalize_checked(cross3(z, x)).ok_or(ExportError::InvalidGeometry)?;
        let frame = Self {
            origin,
            x_axis: x,
            y_axis: y_ortho,
            z_axis: z,
        };
        frame.validate_orthonormal()?;
        Ok(frame)
    }

    /// Verify finite, unit-length, mutually orthogonal, right-handed axes.
    pub fn validate_orthonormal(&self) -> Result<(), ExportError> {
        if !finite3(self.origin)
            || !finite3(self.x_axis)
            || !finite3(self.y_axis)
            || !finite3(self.z_axis)
        {
            return Err(ExportError::NonFinite);
        }
        let lx = norm3(self.x_axis);
        let ly = norm3(self.y_axis);
        let lz = norm3(self.z_axis);
        if (lx - 1.0).abs() > ORTHO_TOL
            || (ly - 1.0).abs() > ORTHO_TOL
            || (lz - 1.0).abs() > ORTHO_TOL
        {
            return Err(ExportError::InvalidGeometry);
        }
        if dot3(self.x_axis, self.y_axis).abs() > ORTHO_TOL
            || dot3(self.x_axis, self.z_axis).abs() > ORTHO_TOL
            || dot3(self.y_axis, self.z_axis).abs() > ORTHO_TOL
        {
            return Err(ExportError::InvalidGeometry);
        }
        let det = dot3(cross3(self.x_axis, self.y_axis), self.z_axis);
        if !det.is_finite() || (det - 1.0).abs() > DET_TOL {
            return Err(ExportError::InvalidGeometry);
        }
        Ok(())
    }
}

/// Exact planar face of an analytic box solid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalyticPlanarFace {
    pub origin: Point3,
    pub normal: Vec3,
    pub ref_dir: Vec3,
    pub corners: [Point3; 4],
}

/// Exact analytic box solid parameterized by its base corner `frame` and positive extents.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalyticBox {
    pub frame: AnalyticFrame,
    pub dx: f64,
    pub dy: f64,
    pub dz: f64,
}

impl AnalyticBox {
    /// Construct a world-aligned analytic box with base corner at `min_corner`.
    pub fn new_axis_aligned(
        min_corner: Point3,
        dx: f64,
        dy: f64,
        dz: f64,
    ) -> Result<Self, ExportError> {
        Self::new_in_frame(AnalyticFrame::at(min_corner), dx, dy, dz)
    }

    /// Construct an analytic box in an explicit orthonormal `frame`.
    pub fn new_in_frame(
        frame: AnalyticFrame,
        dx: f64,
        dy: f64,
        dz: f64,
    ) -> Result<Self, ExportError> {
        frame.validate_orthonormal()?;
        if !dx.is_finite() || !dy.is_finite() || !dz.is_finite() {
            return Err(ExportError::NonFinite);
        }
        if dx <= NORM_EPS || dy <= NORM_EPS || dz <= NORM_EPS {
            return Err(ExportError::InvalidGeometry);
        }
        Ok(Self { frame, dx, dy, dz })
    }

    /// Evaluate a local point `(u, v, w)` in the box's frame.
    fn eval(&self, u: f64, v: f64, w: f64) -> Result<Point3, ExportError> {
        let p = [
            self.frame.origin[0]
                + self.frame.x_axis[0] * u
                + self.frame.y_axis[0] * v
                + self.frame.z_axis[0] * w,
            self.frame.origin[1]
                + self.frame.x_axis[1] * u
                + self.frame.y_axis[1] * v
                + self.frame.z_axis[1] * w,
            self.frame.origin[2]
                + self.frame.x_axis[2] * u
                + self.frame.y_axis[2] * v
                + self.frame.z_axis[2] * w,
        ];
        if !finite3(p) {
            return Err(ExportError::NonFinite);
        }
        Ok(p)
    }

    /// Exact 8 corners of the box in `(u, v, w)` bit order:
    /// 0:(0,0,0), 1:(dx,0,0), 2:(0,dy,0), 3:(dx,dy,0),
    /// 4:(0,0,dz), 5:(dx,0,dz), 6:(0,dy,dz), 7:(dx,dy,dz).
    pub fn corners(&self) -> Result<[Point3; 8], ExportError> {
        Ok([
            self.eval(0.0, 0.0, 0.0)?,
            self.eval(self.dx, 0.0, 0.0)?,
            self.eval(0.0, self.dy, 0.0)?,
            self.eval(self.dx, self.dy, 0.0)?,
            self.eval(0.0, 0.0, self.dz)?,
            self.eval(self.dx, 0.0, self.dz)?,
            self.eval(0.0, self.dy, self.dz)?,
            self.eval(self.dx, self.dy, self.dz)?,
        ])
    }

    /// Exact 6 planar faces with outward normals and CCW corner loops.
    pub fn faces(&self) -> Result<[AnalyticPlanarFace; 6], ExportError> {
        let c = self.corners()?;
        let x = self.frame.x_axis;
        let y = self.frame.y_axis;
        let z = self.frame.z_axis;
        let nx = neg3(x);
        let ny = neg3(y);
        let nz = neg3(z);
        Ok([
            // Bottom (-Z)
            AnalyticPlanarFace {
                origin: c[0],
                normal: nz,
                ref_dir: x,
                corners: [c[0], c[2], c[3], c[1]],
            },
            // Top (+Z)
            AnalyticPlanarFace {
                origin: c[4],
                normal: z,
                ref_dir: x,
                corners: [c[4], c[5], c[7], c[6]],
            },
            // Front (-Y)
            AnalyticPlanarFace {
                origin: c[0],
                normal: ny,
                ref_dir: x,
                corners: [c[0], c[1], c[5], c[4]],
            },
            // Back (+Y)
            AnalyticPlanarFace {
                origin: c[2],
                normal: y,
                ref_dir: nx,
                corners: [c[2], c[6], c[7], c[3]],
            },
            // Left (-X)
            AnalyticPlanarFace {
                origin: c[0],
                normal: nx,
                ref_dir: ny,
                corners: [c[0], c[4], c[6], c[2]],
            },
            // Right (+X)
            AnalyticPlanarFace {
                origin: c[1],
                normal: x,
                ref_dir: y,
                corners: [c[1], c[3], c[7], c[5]],
            },
        ])
    }

    /// Tessellate the analytic box into 8 corner vertices and 12 triangles.
    pub fn tessellate(&self) -> Result<(Vec<Point3>, Vec<[u32; 3]>), ExportError> {
        let c = self.corners()?;
        let tris = vec![
            // -Z
            [0, 2, 3],
            [0, 3, 1],
            // +Z
            [4, 5, 7],
            [4, 7, 6],
            // -Y
            [0, 1, 5],
            [0, 5, 4],
            // +Y
            [2, 6, 7],
            [2, 7, 3],
            // -X
            [0, 4, 6],
            [0, 6, 2],
            // +X
            [1, 3, 7],
            [1, 7, 5],
        ];
        Ok((c.to_vec(), tris))
    }
}

/// Exact analytic cylinder solid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalyticCylinder {
    pub frame: AnalyticFrame,
    pub radius: f64,
    pub height: f64,
}

/// Exact analytic sphere solid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalyticSphere {
    pub frame: AnalyticFrame,
    pub radius: f64,
}

/// Exact rational or non-rational NURBS curve.
#[derive(Clone, Debug, PartialEq)]
pub struct AnalyticNurbsCurve {
    pub degree: u32,
    pub rational: bool,
    pub closed: bool,
    pub control_points: Vec<[f64; 4]>,
    pub knots: Vec<f64>,
}

/// Exact polyline curve.
#[derive(Clone, Debug, PartialEq)]
pub struct AnalyticPolyline {
    pub points: Vec<Point3>,
    pub closed: bool,
}

/// Authoritative exact master geometry of a document object.
#[derive(Clone, Debug, PartialEq)]
pub enum ExactMaster {
    Box(AnalyticBox),
    Cylinder(AnalyticCylinder),
    Sphere(AnalyticSphere),
    NurbsCurve(AnalyticNurbsCurve),
    Polyline(AnalyticPolyline),
    MeshOnly {
        vertices: Vec<Point3>,
        triangles: Vec<[u32; 3]>,
    },
}

/// Parametric build recipe stored alongside the exact master.
#[derive(Clone, Debug, PartialEq)]
pub enum BuildRecipe {
    Box {
        frame: AnalyticFrame,
        dx: f64,
        dy: f64,
        dz: f64,
    },
    Cylinder {
        frame: AnalyticFrame,
        radius: f64,
        height: f64,
    },
    Sphere {
        frame: AnalyticFrame,
        radius: f64,
    },
    NurbsCurve {
        degree: u32,
        rational: bool,
        closed: bool,
        control_points: Vec<[f64; 4]>,
        knots: Vec<f64>,
    },
    Polyline {
        points: Vec<Point3>,
        closed: bool,
    },
    MeshOnly,
}

/// Viewport display tessellation proxy.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayProxy {
    pub vertices: Vec<Point3>,
    pub triangles: Vec<[u32; 3]>,
}

/// Complete immutable document object snapshot admitted to `ExportWithOrigin`.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportObject {
    pub id: [u8; 16],
    pub name: String,
    pub layer: String,
    pub master: ExactMaster,
    pub recipe: BuildRecipe,
    pub display_proxy: DisplayProxy,
}

impl ExportObject {
    /// Construct a coherent `Box` export object (analytic master + matching recipe + display proxy).
    pub fn box_object(
        id: [u8; 16],
        name: &str,
        layer: &str,
        box_geom: AnalyticBox,
    ) -> Result<Self, ExportError> {
        let (vertices, triangles) = box_geom.tessellate()?;
        Ok(Self {
            id,
            name: name.to_owned(),
            layer: layer.to_owned(),
            master: ExactMaster::Box(box_geom),
            recipe: BuildRecipe::Box {
                frame: box_geom.frame,
                dx: box_geom.dx,
                dy: box_geom.dy,
                dz: box_geom.dz,
            },
            display_proxy: DisplayProxy {
                vertices,
                triangles,
            },
        })
    }

    /// Construct a coherent `Cylinder` export object.
    pub fn cylinder_object(
        id: [u8; 16],
        name: &str,
        layer: &str,
        cyl: AnalyticCylinder,
    ) -> Result<Self, ExportError> {
        cyl.frame.validate_orthonormal()?;
        if !cyl.radius.is_finite()
            || !cyl.height.is_finite()
            || cyl.radius <= NORM_EPS
            || cyl.height <= NORM_EPS
        {
            return Err(ExportError::InvalidGeometry);
        }
        let (vertices, triangles) = tessellate_cylinder(&cyl, 24)?;
        Ok(Self {
            id,
            name: name.to_owned(),
            layer: layer.to_owned(),
            master: ExactMaster::Cylinder(cyl),
            recipe: BuildRecipe::Cylinder {
                frame: cyl.frame,
                radius: cyl.radius,
                height: cyl.height,
            },
            display_proxy: DisplayProxy {
                vertices,
                triangles,
            },
        })
    }

    /// Construct a coherent `Sphere` export object.
    pub fn sphere_object(
        id: [u8; 16],
        name: &str,
        layer: &str,
        sphere: AnalyticSphere,
    ) -> Result<Self, ExportError> {
        sphere.frame.validate_orthonormal()?;
        if !sphere.radius.is_finite() || sphere.radius <= NORM_EPS {
            return Err(ExportError::InvalidGeometry);
        }
        let (vertices, triangles) = tessellate_sphere(&sphere, 16, 8)?;
        Ok(Self {
            id,
            name: name.to_owned(),
            layer: layer.to_owned(),
            master: ExactMaster::Sphere(sphere),
            recipe: BuildRecipe::Sphere {
                frame: sphere.frame,
                radius: sphere.radius,
            },
            display_proxy: DisplayProxy {
                vertices,
                triangles,
            },
        })
    }
}

/// Output produced by `export_with_origin` from a read-only snapshot of document objects.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportOutput {
    pub format: ExportFormat,
    pub unit: ModelUnit,
    pub transformed_objects: Vec<ExportObject>,
    pub bytes: Vec<u8>,
    pub object_count: usize,
    pub analytic_solid_count: usize,
}

/// Analytic surface type extracted from a re-parsed STEP file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepSurfaceKind {
    Plane,
    CylindricalSurface,
    SphericalSurface,
}

/// Verified face geometry extracted directly from STEP entities.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StepFaceRecord {
    pub surface_kind: StepSurfaceKind,
    pub origin: Point3,
    pub normal: Vec3,
    pub ref_dir: Vec3,
}

/// Verification summary parsed from an exported ISO-10303-21 STEP file.
#[derive(Clone, Debug, PartialEq)]
pub struct StepVerificationSummary {
    pub schema: StepSchema,
    pub unit_token: String,
    pub solid_count: usize,
    pub faces: Vec<StepFaceRecord>,
    pub vertices: Vec<Point3>,
}

/// Coherently transform an `ExportObject`'s exact master, parametric recipe,
/// and display proxy into the `OriginFrameTransform` frame without mutating `obj`.
pub fn transform_export_object(
    obj: &ExportObject,
    xform: &OriginFrameTransform,
) -> Result<ExportObject, ExportError> {
    verify_master_recipe_coherence(obj)?;

    let master = transform_master(&obj.master, xform)?;
    let recipe = transform_recipe(&obj.recipe, xform)?;
    let display_proxy = transform_display_proxy(&obj.display_proxy, xform)?;

    let out = ExportObject {
        id: obj.id,
        name: obj.name.clone(),
        layer: obj.layer.clone(),
        master,
        recipe,
        display_proxy,
    };
    verify_master_recipe_coherence(&out)?;
    Ok(out)
}

fn transform_master(
    master: &ExactMaster,
    xform: &OriginFrameTransform,
) -> Result<ExactMaster, ExportError> {
    match master {
        ExactMaster::Box(b) => {
            let frame = xform.transform_frame(&b.frame)?;
            Ok(ExactMaster::Box(AnalyticBox::new_in_frame(
                frame, b.dx, b.dy, b.dz,
            )?))
        }
        ExactMaster::Cylinder(c) => {
            let frame = xform.transform_frame(&c.frame)?;
            Ok(ExactMaster::Cylinder(AnalyticCylinder {
                frame,
                radius: c.radius,
                height: c.height,
            }))
        }
        ExactMaster::Sphere(s) => {
            let frame = xform.transform_frame(&s.frame)?;
            Ok(ExactMaster::Sphere(AnalyticSphere {
                frame,
                radius: s.radius,
            }))
        }
        ExactMaster::NurbsCurve(curve) => {
            let mut control_points = Vec::with_capacity(curve.control_points.len());
            for cp in &curve.control_points {
                let p = xform.transform_point([cp[0], cp[1], cp[2]])?;
                if !cp[3].is_finite() || cp[3] <= 0.0 {
                    return Err(ExportError::InvalidGeometry);
                }
                control_points.push([p[0], p[1], p[2], cp[3]]);
            }
            Ok(ExactMaster::NurbsCurve(AnalyticNurbsCurve {
                degree: curve.degree,
                rational: curve.rational,
                closed: curve.closed,
                control_points,
                knots: curve.knots.clone(),
            }))
        }
        ExactMaster::Polyline(pl) => {
            let mut points = Vec::with_capacity(pl.points.len());
            for &pt in &pl.points {
                points.push(xform.transform_point(pt)?);
            }
            Ok(ExactMaster::Polyline(AnalyticPolyline {
                points,
                closed: pl.closed,
            }))
        }
        ExactMaster::MeshOnly {
            vertices,
            triangles,
        } => {
            let mut out_verts = Vec::with_capacity(vertices.len());
            for &v in vertices {
                out_verts.push(xform.transform_point(v)?);
            }
            Ok(ExactMaster::MeshOnly {
                vertices: out_verts,
                triangles: triangles.clone(),
            })
        }
    }
}

fn transform_recipe(
    recipe: &BuildRecipe,
    xform: &OriginFrameTransform,
) -> Result<BuildRecipe, ExportError> {
    match recipe {
        BuildRecipe::Box { frame, dx, dy, dz } => Ok(BuildRecipe::Box {
            frame: xform.transform_frame(frame)?,
            dx: *dx,
            dy: *dy,
            dz: *dz,
        }),
        BuildRecipe::Cylinder {
            frame,
            radius,
            height,
        } => Ok(BuildRecipe::Cylinder {
            frame: xform.transform_frame(frame)?,
            radius: *radius,
            height: *height,
        }),
        BuildRecipe::Sphere { frame, radius } => Ok(BuildRecipe::Sphere {
            frame: xform.transform_frame(frame)?,
            radius: *radius,
        }),
        BuildRecipe::NurbsCurve {
            degree,
            rational,
            closed,
            control_points,
            knots,
        } => {
            let mut out_cps = Vec::with_capacity(control_points.len());
            for cp in control_points {
                let p = xform.transform_point([cp[0], cp[1], cp[2]])?;
                out_cps.push([p[0], p[1], p[2], cp[3]]);
            }
            Ok(BuildRecipe::NurbsCurve {
                degree: *degree,
                rational: *rational,
                closed: *closed,
                control_points: out_cps,
                knots: knots.clone(),
            })
        }
        BuildRecipe::Polyline { points, closed } => {
            let mut out_pts = Vec::with_capacity(points.len());
            for &pt in points {
                out_pts.push(xform.transform_point(pt)?);
            }
            Ok(BuildRecipe::Polyline {
                points: out_pts,
                closed: *closed,
            })
        }
        BuildRecipe::MeshOnly => Ok(BuildRecipe::MeshOnly),
    }
}

fn transform_display_proxy(
    proxy: &DisplayProxy,
    xform: &OriginFrameTransform,
) -> Result<DisplayProxy, ExportError> {
    let mut vertices = Vec::with_capacity(proxy.vertices.len());
    for &v in &proxy.vertices {
        vertices.push(xform.transform_point(v)?);
    }
    Ok(DisplayProxy {
        vertices,
        triangles: proxy.triangles.clone(),
    })
}

/// Verify that an object's exact master and parametric recipe agree.
pub fn verify_master_recipe_coherence(obj: &ExportObject) -> Result<(), ExportError> {
    match (&obj.master, &obj.recipe) {
        (ExactMaster::Box(b), BuildRecipe::Box { frame, dx, dy, dz }) => {
            if !frames_close(&b.frame, frame, 1.0e-9)
                || (b.dx - *dx).abs() > 1.0e-9
                || (b.dy - *dy).abs() > 1.0e-9
                || (b.dz - *dz).abs() > 1.0e-9
            {
                return Err(ExportError::MasterRecipeMismatch);
            }
            Ok(())
        }
        (
            ExactMaster::Cylinder(c),
            BuildRecipe::Cylinder {
                frame,
                radius,
                height,
            },
        ) => {
            if !frames_close(&c.frame, frame, 1.0e-9)
                || (c.radius - *radius).abs() > 1.0e-9
                || (c.height - *height).abs() > 1.0e-9
            {
                return Err(ExportError::MasterRecipeMismatch);
            }
            Ok(())
        }
        (ExactMaster::Sphere(s), BuildRecipe::Sphere { frame, radius }) => {
            if !frames_close(&s.frame, frame, 1.0e-9) || (s.radius - *radius).abs() > 1.0e-9 {
                return Err(ExportError::MasterRecipeMismatch);
            }
            Ok(())
        }
        (
            ExactMaster::NurbsCurve(c),
            BuildRecipe::NurbsCurve {
                degree,
                rational,
                closed,
                control_points,
                knots,
            },
        ) => {
            if c.degree != *degree
                || c.rational != *rational
                || c.closed != *closed
                || c.control_points.len() != control_points.len()
                || c.knots != *knots
            {
                return Err(ExportError::MasterRecipeMismatch);
            }
            for (a, b) in c.control_points.iter().zip(control_points.iter()) {
                if !vec4_close(*a, *b, 1.0e-9) {
                    return Err(ExportError::MasterRecipeMismatch);
                }
            }
            Ok(())
        }
        (ExactMaster::Polyline(p), BuildRecipe::Polyline { points, closed }) => {
            if p.closed != *closed || p.points.len() != points.len() {
                return Err(ExportError::MasterRecipeMismatch);
            }
            for (a, b) in p.points.iter().zip(points.iter()) {
                if !vec3_close(*a, *b, 1.0e-9) {
                    return Err(ExportError::MasterRecipeMismatch);
                }
            }
            Ok(())
        }
        (ExactMaster::MeshOnly { .. }, BuildRecipe::MeshOnly) => Ok(()),
        _ => Err(ExportError::MasterRecipeMismatch),
    }
}

/// Execute a read-only `ExportWithOrigin` snapshot on `objects` without mutating them.
pub fn export_with_origin(
    objects: &[ExportObject],
    base_point: Point3,
    cplane: CPlaneOrientation,
    file_path: &str,
    options: &ExportOptions,
) -> Result<ExportOutput, ExportError> {
    if objects.is_empty() {
        return Err(ExportError::EmptySelection);
    }
    if objects.len() > MAX_EXPORT_OBJECTS {
        return Err(ExportError::LimitExceeded);
    }
    let _trimmed_path = validate_file_path_str(file_path)?;
    options.validate()?;

    let xform = OriginFrameTransform::build(base_point, cplane)?;
    let mut transformed = Vec::with_capacity(objects.len());
    let mut analytic_solid_count = 0usize;
    for obj in objects {
        let tx_obj = transform_export_object(obj, &xform)?;
        if matches!(
            tx_obj.master,
            ExactMaster::Box(_) | ExactMaster::Cylinder(_) | ExactMaster::Sphere(_)
        ) {
            analytic_solid_count = analytic_solid_count
                .checked_add(1)
                .ok_or(ExportError::LimitExceeded)?;
        }
        transformed.push(tx_obj);
    }

    let bytes = match options.format {
        ExportFormat::Step => encode_step(&transformed, options.step_schema, options.unit)?,
        ExportFormat::Obj => encode_obj(&transformed)?,
        ExportFormat::Stl => encode_stl(&transformed, options.binary_stl)?,
        ExportFormat::Iges => encode_iges(&transformed, options.unit)?,
        ExportFormat::OpenNurbs3dm => encode_opennurbs_snapshot(&transformed, options)?,
    };

    Ok(ExportOutput {
        format: options.format,
        unit: options.unit,
        object_count: transformed.len(),
        analytic_solid_count,
        transformed_objects: transformed,
        bytes,
    })
}

/// Validate a non-empty bounded export file path without performing filesystem I/O.
pub fn validate_file_path_str(path: &str) -> Result<&str, ExportError> {
    let trimmed = path.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_PATH_BYTES
        || trimmed.contains('\0')
        || trimmed.ends_with('/')
        || trimmed.ends_with('\\')
    {
        return Err(ExportError::InvalidFilePath);
    }
    let basename = trimmed.rsplit(['/', '\\']).next().unwrap_or("").trim();
    if basename.is_empty() || basename == "." || basename == ".." {
        return Err(ExportError::InvalidFilePath);
    }
    if let Some((stem, _ext)) = basename.rsplit_once('.') {
        if stem.trim().is_empty() {
            return Err(ExportError::InvalidFilePath);
        }
    }
    Ok(trimmed)
}

// ---------------------------------------------------------------------------
// STEP AP214 / AP203 encoder (reads ONLY ExactMaster, never DisplayProxy)
// ---------------------------------------------------------------------------

struct StepBuilder {
    next_id: usize,
    lines: Vec<String>,
}

impl StepBuilder {
    fn new() -> Self {
        Self {
            next_id: 1,
            lines: Vec::new(),
        }
    }

    fn emit(&mut self, body: &str) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        self.lines.push(format!("#{id}={body};"));
        id
    }

    fn point(&mut self, p: Point3) -> usize {
        self.emit(&format!(
            "CARTESIAN_POINT('',({},{},{}))",
            fmt_step_f64(p[0]),
            fmt_step_f64(p[1]),
            fmt_step_f64(p[2])
        ))
    }

    fn dir(&mut self, d: Vec3) -> usize {
        self.emit(&format!(
            "DIRECTION('',({},{},{}))",
            fmt_step_f64(d[0]),
            fmt_step_f64(d[1]),
            fmt_step_f64(d[2])
        ))
    }

    fn axis2(&mut self, origin: Point3, z_dir: Vec3, x_dir: Vec3) -> usize {
        let p = self.point(origin);
        let zd = self.dir(z_dir);
        let xd = self.dir(x_dir);
        self.emit(&format!("AXIS2_PLACEMENT_3D('',#{p},#{zd},#{xd})"))
    }
}

fn fmt_step_f64(v: f64) -> String {
    let clean = if v.abs() <= 1.0e-15 { 0.0 } else { v };
    let s = format_9g(clean);
    if s.contains('.') || s.contains('e') || s.contains('E') {
        s
    } else {
        format!("{s}.")
    }
}

/// Encode exact analytic solids to ISO-10303-21 STEP AP214 or AP203.
/// Reads strictly from `obj.master`; refuses `MeshOnly` or non-solid curves.
pub fn encode_step(
    objects: &[ExportObject],
    schema: StepSchema,
    unit: ModelUnit,
) -> Result<Vec<u8>, ExportError> {
    let mut b = StepBuilder::new();
    let world_ax = b.axis2([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]);
    let unit_entity = match unit {
        ModelUnit::Millimeters => b.emit("(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.))"),
        ModelUnit::Centimeters => b.emit("(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.CENTI.,.METRE.))"),
        ModelUnit::Meters => b.emit("(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT($,.METRE.))"),
        ModelUnit::Inches => {
            let mm = b.emit("(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.))");
            let meas = b.emit(&format!(
                "LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4),#{mm})"
            ));
            let dim = b.emit("DIMENSIONAL_EXPONENTS(1.,0.,0.,0.,0.,0.,0.)");
            b.emit(&format!(
                "(CONVERSION_BASED_UNIT('INCH',#{meas})LENGTH_UNIT()NAMED_UNIT(#{dim}))"
            ))
        }
        ModelUnit::Feet => {
            let mm = b.emit("(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.))");
            let meas = b.emit(&format!(
                "LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(304.8),#{mm})"
            ));
            let dim = b.emit("DIMENSIONAL_EXPONENTS(1.,0.,0.,0.,0.,0.,0.)");
            b.emit(&format!(
                "(CONVERSION_BASED_UNIT('FOOT',#{meas})LENGTH_UNIT()NAMED_UNIT(#{dim}))"
            ))
        }
    };
    let ang_unit = b.emit("(NAMED_UNIT(*)PLANE_ANGLE_UNIT()SI_UNIT($,.RADIAN.))");
    let solid_ang = b.emit("(NAMED_UNIT(*)SOLID_ANGLE_UNIT()SI_UNIT($,.STERADIAN.))");
    let ctx = b.emit(&format!(
        "(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((#{unit_entity}))GLOBAL_UNIT_ASSIGNED_CONTEXT((#{unit_entity},#{ang_unit},#{solid_ang}))REPRESENTATION_CONTEXT('Narwhal3D','3D'))"
    ));

    let mut rep_items = vec![world_ax];
    for obj in objects {
        match &obj.master {
            ExactMaster::Box(box_geom) => {
                let solid_id = emit_step_box(&mut b, &obj.name, box_geom)?;
                rep_items.push(solid_id);
            }
            ExactMaster::Cylinder(cyl) => {
                let solid_id = emit_step_cylinder(&mut b, &obj.name, cyl)?;
                rep_items.push(solid_id);
            }
            ExactMaster::Sphere(sphere) => {
                let solid_id = emit_step_sphere(&mut b, &obj.name, sphere)?;
                rep_items.push(solid_id);
            }
            ExactMaster::MeshOnly { .. }
            | ExactMaster::NurbsCurve(_)
            | ExactMaster::Polyline(_) => {
                return Err(ExportError::NonAnalyticMasterForStep);
            }
        }
    }

    let items_list = rep_items
        .iter()
        .map(|id| format!("#{id}"))
        .collect::<Vec<_>>()
        .join(",");
    let brep_rep = b.emit(&format!(
        "ADVANCED_BREP_SHAPE_REPRESENTATION('Narwhal3D',({items_list}),#{ctx})"
    ));
    let app_ctx = match schema {
        StepSchema::Ap214 => b.emit("APPLICATION_CONTEXT('automotive design')"),
        StepSchema::Ap203 => b.emit("APPLICATION_CONTEXT('configuration controlled 3d design of mechanical parts and assemblies')"),
    };
    let prod = b.emit("PRODUCT('NarwhalExport','NarwhalExport','',(#1))");
    let _ = prod;
    let pds = b.emit(&format!("PRODUCT_DEFINITION_SHAPE('','',#{app_ctx})"));
    let _ = b.emit(&format!(
        "SHAPE_DEFINITION_REPRESENTATION(#{pds},#{brep_rep})"
    ));

    let schema_line = match schema {
        StepSchema::Ap214 => "FILE_SCHEMA(('AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }'));",
        StepSchema::Ap203 => "FILE_SCHEMA(('CONFIG_CONTROL_DESIGN'));",
    };

    let mut out = String::new();
    let _ = writeln!(out, "ISO-10303-21;");
    let _ = writeln!(out, "HEADER;");
    let _ = writeln!(
        out,
        "FILE_DESCRIPTION(('Narwhal3D Exact Analytic STEP Export ({})'),'2;1');",
        unit.step_unit_token()
    );
    let _ = writeln!(
        out,
        "FILE_NAME('export.step','2026-01-01T00:00:00',('Narwhal3D'),('Narwhal3D'),'Narwhal3D','Narwhal3D','');"
    );
    let _ = writeln!(out, "{schema_line}");
    let _ = writeln!(out, "ENDSEC;");
    let _ = writeln!(out, "DATA;");
    for line in &b.lines {
        let _ = writeln!(out, "{line}");
    }
    let _ = writeln!(out, "ENDSEC;");
    let _ = writeln!(out, "END-ISO-10303-21;");
    Ok(out.into_bytes())
}

fn emit_step_box(
    b: &mut StepBuilder,
    name: &str,
    box_geom: &AnalyticBox,
) -> Result<usize, ExportError> {
    let faces = box_geom.faces()?;
    let mut face_ids = Vec::with_capacity(6);
    for face in &faces {
        let ax = b.axis2(face.origin, face.normal, face.ref_dir);
        let plane = b.emit(&format!("PLANE('',#{ax})"));
        let mut vp_ids = [0usize; 4];
        for (idx, corner) in face.corners.iter().enumerate() {
            let cp = b.point(*corner);
            if let Some(slot) = vp_ids.get_mut(idx) {
                *slot = b.emit(&format!("VERTEX_POINT('',#{cp})"));
            }
        }
        let mut oe_ids = Vec::with_capacity(4);
        for idx in 0..4 {
            let next = (idx + 1) % 4;
            let p0 = face
                .corners
                .get(idx)
                .copied()
                .ok_or(ExportError::InvalidGeometry)?;
            let p1 = face
                .corners
                .get(next)
                .copied()
                .ok_or(ExportError::InvalidGeometry)?;
            let v0 = *vp_ids.get(idx).ok_or(ExportError::InvalidGeometry)?;
            let v1 = *vp_ids.get(next).ok_or(ExportError::InvalidGeometry)?;
            let edge_vec = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
            let edge_dir = normalize_checked(edge_vec).ok_or(ExportError::InvalidGeometry)?;
            let p0_id = b.point(p0);
            let dir_id = b.dir(edge_dir);
            let vec_id = b.emit(&format!("VECTOR('',#{dir_id},1.)"));
            let line_id = b.emit(&format!("LINE('',#{p0_id},#{vec_id})"));
            let ec_id = b.emit(&format!("EDGE_CURVE('',#{v0},#{v1},#{line_id},.T.)"));
            let oe_id = b.emit(&format!("ORIENTED_EDGE('',*,*,#{ec_id},.T.)"));
            oe_ids.push(format!("#{oe_id}"));
        }
        let loop_id = b.emit(&format!("EDGE_LOOP('',({}))", oe_ids.join(",")));
        let bound_id = b.emit(&format!("FACE_OUTER_BOUND('',#{loop_id},.T.)"));
        let af_id = b.emit(&format!("ADVANCED_FACE('',(#{bound_id}),#{plane},.T.)"));
        face_ids.push(format!("#{af_id}"));
    }
    let shell_id = b.emit(&format!("CLOSED_SHELL('',({}))", face_ids.join(",")));
    let safe_name = sanitize_step_str(name);
    Ok(b.emit(&format!("MANIFOLD_SOLID_BREP('{safe_name}',#{shell_id})")))
}

fn emit_step_cylinder(
    b: &mut StepBuilder,
    name: &str,
    cyl: &AnalyticCylinder,
) -> Result<usize, ExportError> {
    cyl.frame.validate_orthonormal()?;
    if !cyl.radius.is_finite()
        || !cyl.height.is_finite()
        || cyl.radius <= NORM_EPS
        || cyl.height <= NORM_EPS
    {
        return Err(ExportError::InvalidGeometry);
    }
    let base_ax = b.axis2(cyl.frame.origin, cyl.frame.z_axis, cyl.frame.x_axis);
    let cyl_srf = b.emit(&format!(
        "CYLINDRICAL_SURFACE('',#{base_ax},{})",
        fmt_step_f64(cyl.radius)
    ));
    let top_origin = [
        cyl.frame.origin[0] + cyl.frame.z_axis[0] * cyl.height,
        cyl.frame.origin[1] + cyl.frame.z_axis[1] * cyl.height,
        cyl.frame.origin[2] + cyl.frame.z_axis[2] * cyl.height,
    ];
    let bot_ax = b.axis2(cyl.frame.origin, neg3(cyl.frame.z_axis), cyl.frame.x_axis);
    let bot_plane = b.emit(&format!("PLANE('',#{bot_ax})"));
    let top_ax = b.axis2(top_origin, cyl.frame.z_axis, cyl.frame.x_axis);
    let top_plane = b.emit(&format!("PLANE('',#{top_ax})"));

    let p_bot = [
        cyl.frame.origin[0] + cyl.frame.x_axis[0] * cyl.radius,
        cyl.frame.origin[1] + cyl.frame.x_axis[1] * cyl.radius,
        cyl.frame.origin[2] + cyl.frame.x_axis[2] * cyl.radius,
    ];
    let p_top = [
        top_origin[0] + cyl.frame.x_axis[0] * cyl.radius,
        top_origin[1] + cyl.frame.x_axis[1] * cyl.radius,
        top_origin[2] + cyl.frame.x_axis[2] * cyl.radius,
    ];
    let cp_bot = b.point(p_bot);
    let cp_top = b.point(p_top);
    let vp_bot = b.emit(&format!("VERTEX_POINT('',#{cp_bot})"));
    let vp_top = b.emit(&format!("VERTEX_POINT('',#{cp_top})"));

    let c_bot = b.emit(&format!(
        "CIRCLE('',#{base_ax},{})",
        fmt_step_f64(cyl.radius)
    ));
    let c_top = b.emit(&format!(
        "CIRCLE('',#{top_ax},{})",
        fmt_step_f64(cyl.radius)
    ));
    let ec_bot = b.emit(&format!("EDGE_CURVE('',#{vp_bot},#{vp_bot},#{c_bot},.T.)"));
    let ec_top = b.emit(&format!("EDGE_CURVE('',#{vp_top},#{vp_top},#{c_top},.T.)"));
    let oe_bot = b.emit(&format!("ORIENTED_EDGE('',*,*,#{ec_bot},.T.)"));
    let oe_top = b.emit(&format!("ORIENTED_EDGE('',*,*,#{ec_top},.T.)"));
    let loop_bot = b.emit(&format!("EDGE_LOOP('',(#{oe_bot}))"));
    let loop_top = b.emit(&format!("EDGE_LOOP('',(#{oe_top}))"));
    let b_bot = b.emit(&format!("FACE_OUTER_BOUND('',#{loop_bot},.T.)"));
    let b_top = b.emit(&format!("FACE_OUTER_BOUND('',#{loop_top},.T.)"));

    let af_cyl = b.emit(&format!(
        "ADVANCED_FACE('',(#{b_bot},#{b_top}),#{cyl_srf},.T.)"
    ));
    let af_bot = b.emit(&format!("ADVANCED_FACE('',(#{b_bot}),#{bot_plane},.T.)"));
    let af_top = b.emit(&format!("ADVANCED_FACE('',(#{b_top}),#{top_plane},.T.)"));
    let shell_id = b.emit(&format!("CLOSED_SHELL('',(#{af_cyl},#{af_bot},#{af_top}))"));
    let safe_name = sanitize_step_str(name);
    Ok(b.emit(&format!("MANIFOLD_SOLID_BREP('{safe_name}',#{shell_id})")))
}

fn emit_step_sphere(
    b: &mut StepBuilder,
    name: &str,
    sphere: &AnalyticSphere,
) -> Result<usize, ExportError> {
    sphere.frame.validate_orthonormal()?;
    if !sphere.radius.is_finite() || sphere.radius <= NORM_EPS {
        return Err(ExportError::InvalidGeometry);
    }
    let ax = b.axis2(
        sphere.frame.origin,
        sphere.frame.z_axis,
        sphere.frame.x_axis,
    );
    let srf = b.emit(&format!(
        "SPHERICAL_SURFACE('',#{ax},{})",
        fmt_step_f64(sphere.radius)
    ));
    let af = b.emit(&format!("ADVANCED_FACE('',(),#{srf},.T.)"));
    let shell = b.emit(&format!("CLOSED_SHELL('',(#{af}))"));
    let safe_name = sanitize_step_str(name);
    Ok(b.emit(&format!("MANIFOLD_SOLID_BREP('{safe_name}',#{shell})")))
}

// ---------------------------------------------------------------------------
// STEP coordinate re-import verifier
// ---------------------------------------------------------------------------

/// Re-parse an ISO-10303-21 STEP payload and verify analytic solids, face frames,
/// and vertex coordinates.
pub fn parse_step_verification(step_bytes: &[u8]) -> Result<StepVerificationSummary, ExportError> {
    let text = std::str::from_utf8(step_bytes).map_err(|_| ExportError::StepParseError)?;
    if !text.contains("ISO-10303-21;")
        || !text.contains("HEADER;")
        || !text.contains("DATA;")
        || !text.contains("END-ISO-10303-21;")
    {
        return Err(ExportError::StepParseError);
    }

    let schema = if text.contains("AUTOMOTIVE_DESIGN") {
        StepSchema::Ap214
    } else if text.contains("CONFIG_CONTROL_DESIGN") {
        StepSchema::Ap203
    } else {
        return Err(ExportError::StepParseError);
    };

    let unit_token = if text.contains("CONVERSION_BASED_UNIT('INCH'") {
        "INCH".to_owned()
    } else if text.contains("CONVERSION_BASED_UNIT('FOOT'") {
        "FT".to_owned()
    } else if text.contains("SI_UNIT(.MILLI.,.METRE.)") {
        "MM".to_owned()
    } else if text.contains("SI_UNIT(.CENTI.,.METRE.)") {
        "CM".to_owned()
    } else if text.contains("SI_UNIT($,.METRE.)") {
        "M".to_owned()
    } else {
        "UNKNOWN".to_owned()
    };

    let data_start = text.find("DATA;").ok_or(ExportError::StepParseError)? + 5;
    let data_end = text
        .get(data_start..)
        .and_then(|s| s.find("ENDSEC;"))
        .map(|off| data_start + off)
        .ok_or(ExportError::StepParseError)?;
    let data_sec = text
        .get(data_start..data_end)
        .ok_or(ExportError::StepParseError)?;

    let mut points: HashMap<usize, Point3> = HashMap::new();
    let mut dirs: HashMap<usize, Vec3> = HashMap::new();
    let mut axes: HashMap<usize, (usize, usize, usize)> = HashMap::new();
    let mut surfaces: HashMap<usize, (StepSurfaceKind, usize)> = HashMap::new();
    let mut vertex_point_refs: Vec<usize> = Vec::new();
    let mut advanced_faces: Vec<usize> = Vec::new();
    let mut solid_count = 0usize;

    for raw_stmt in data_sec.split(';') {
        let stmt = raw_stmt.trim();
        if stmt.is_empty() || !stmt.starts_with('#') {
            continue;
        }
        let (id_str, rhs) = stmt.split_once('=').ok_or(ExportError::StepParseError)?;
        let id = id_str
            .trim()
            .trim_start_matches('#')
            .parse::<usize>()
            .map_err(|_| ExportError::StepParseError)?;
        let rhs = rhs.trim();

        if let Some(inner) = rhs.strip_prefix("CARTESIAN_POINT(") {
            let p = parse_step_triple(inner)?;
            points.insert(id, p);
        } else if let Some(inner) = rhs.strip_prefix("DIRECTION(") {
            let d = parse_step_triple(inner)?;
            dirs.insert(id, d);
        } else if let Some(inner) = rhs.strip_prefix("AXIS2_PLACEMENT_3D(") {
            let refs = parse_step_hash_refs(inner)?;
            let p_id = *refs.first().ok_or(ExportError::StepParseError)?;
            let z_id = *refs.get(1).ok_or(ExportError::StepParseError)?;
            let x_id = *refs.get(2).ok_or(ExportError::StepParseError)?;
            axes.insert(id, (p_id, z_id, x_id));
        } else if let Some(inner) = rhs.strip_prefix("PLANE(") {
            let refs = parse_step_hash_refs(inner)?;
            let ax_id = *refs.first().ok_or(ExportError::StepParseError)?;
            surfaces.insert(id, (StepSurfaceKind::Plane, ax_id));
        } else if let Some(inner) = rhs.strip_prefix("CYLINDRICAL_SURFACE(") {
            let refs = parse_step_hash_refs(inner)?;
            let ax_id = *refs.first().ok_or(ExportError::StepParseError)?;
            surfaces.insert(id, (StepSurfaceKind::CylindricalSurface, ax_id));
        } else if let Some(inner) = rhs.strip_prefix("SPHERICAL_SURFACE(") {
            let refs = parse_step_hash_refs(inner)?;
            let ax_id = *refs.first().ok_or(ExportError::StepParseError)?;
            surfaces.insert(id, (StepSurfaceKind::SphericalSurface, ax_id));
        } else if let Some(inner) = rhs.strip_prefix("VERTEX_POINT(") {
            let refs = parse_step_hash_refs(inner)?;
            let pt_id = *refs.first().ok_or(ExportError::StepParseError)?;
            vertex_point_refs.push(pt_id);
        } else if let Some(inner) = rhs.strip_prefix("ADVANCED_FACE(") {
            let refs = parse_step_hash_refs(inner)?;
            let srf_id = *refs.last().ok_or(ExportError::StepParseError)?;
            advanced_faces.push(srf_id);
        } else if rhs.starts_with("MANIFOLD_SOLID_BREP(") {
            solid_count += 1;
        }
    }

    let mut faces = Vec::with_capacity(advanced_faces.len());
    for srf_id in advanced_faces {
        let (kind, ax_id) = surfaces
            .get(&srf_id)
            .copied()
            .ok_or(ExportError::StepParseError)?;
        let (p_id, z_id, x_id) = axes
            .get(&ax_id)
            .copied()
            .ok_or(ExportError::StepParseError)?;
        let origin = points
            .get(&p_id)
            .copied()
            .ok_or(ExportError::StepParseError)?;
        let normal = dirs
            .get(&z_id)
            .copied()
            .ok_or(ExportError::StepParseError)?;
        let ref_dir = dirs
            .get(&x_id)
            .copied()
            .ok_or(ExportError::StepParseError)?;
        faces.push(StepFaceRecord {
            surface_kind: kind,
            origin,
            normal,
            ref_dir,
        });
    }

    let mut vertices = Vec::with_capacity(vertex_point_refs.len());
    for pt_id in vertex_point_refs {
        let pt = points
            .get(&pt_id)
            .copied()
            .ok_or(ExportError::StepParseError)?;
        vertices.push(pt);
    }

    Ok(StepVerificationSummary {
        schema,
        unit_token,
        solid_count,
        faces,
        vertices,
    })
}

fn parse_step_triple(inner: &str) -> Result<Point3, ExportError> {
    let open = inner.find(",(").ok_or(ExportError::StepParseError)?;
    let rest = inner.get(open + 2..).ok_or(ExportError::StepParseError)?;
    let close = rest.find(')').ok_or(ExportError::StepParseError)?;
    let coords = rest.get(..close).ok_or(ExportError::StepParseError)?;
    let mut nums = [0.0_f64; 3];
    let mut count = 0usize;
    for part in coords.split(',') {
        let val = part
            .trim()
            .parse::<f64>()
            .map_err(|_| ExportError::StepParseError)?;
        if !val.is_finite() {
            return Err(ExportError::StepParseError);
        }
        if let Some(slot) = nums.get_mut(count) {
            *slot = val;
            count += 1;
        } else {
            return Err(ExportError::StepParseError);
        }
    }
    if count != 3 {
        return Err(ExportError::StepParseError);
    }
    Ok(nums)
}

fn parse_step_hash_refs(inner: &str) -> Result<Vec<usize>, ExportError> {
    let mut refs = Vec::new();
    let bytes = inner.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes.get(i).copied() == Some(b'#') {
            i += 1;
            let start = i;
            while bytes.get(i).is_some_and(|b| b.is_ascii_digit()) {
                i += 1;
            }
            if i > start {
                let s = inner.get(start..i).ok_or(ExportError::StepParseError)?;
                let id = s
                    .parse::<usize>()
                    .map_err(|_| ExportError::StepParseError)?;
                refs.push(id);
                continue;
            }
        }
        i += 1;
    }
    Ok(refs)
}

// ---------------------------------------------------------------------------
// OBJ, STL, IGES, and 3DM snapshot encoders
// ---------------------------------------------------------------------------

fn object_mesh(obj: &ExportObject) -> Result<(Vec<Point3>, Vec<[u32; 3]>), ExportError> {
    match &obj.master {
        ExactMaster::Box(b) => b.tessellate(),
        ExactMaster::Cylinder(c) => tessellate_cylinder(c, 24),
        ExactMaster::Sphere(s) => tessellate_sphere(s, 16, 8),
        ExactMaster::MeshOnly {
            vertices,
            triangles,
        } => Ok((vertices.clone(), triangles.clone())),
        ExactMaster::NurbsCurve(_) | ExactMaster::Polyline(_) => Err(ExportError::InvalidGeometry),
    }
}

fn encode_obj(objects: &[ExportObject]) -> Result<Vec<u8>, ExportError> {
    let mut out = String::from("# Narwhal 3D\n");
    let mut offset = 1usize;
    for obj in objects {
        let (verts, tris) = object_mesh(obj)?;
        let _ = writeln!(out, "o {}", sanitize_obj_name(&obj.name));
        for v in &verts {
            let _ = writeln!(
                out,
                "v {} {} {}",
                format_9g(clean_zero(v[0])),
                format_9g(clean_zero(v[1])),
                format_9g(clean_zero(v[2]))
            );
        }
        for tri in &tris {
            let a = offset
                .checked_add(tri[0] as usize)
                .ok_or(ExportError::LimitExceeded)?;
            let b = offset
                .checked_add(tri[1] as usize)
                .ok_or(ExportError::LimitExceeded)?;
            let c = offset
                .checked_add(tri[2] as usize)
                .ok_or(ExportError::LimitExceeded)?;
            let _ = writeln!(out, "f {a} {b} {c}");
        }
        offset = offset
            .checked_add(verts.len())
            .ok_or(ExportError::LimitExceeded)?;
    }
    Ok(out.into_bytes())
}

fn encode_stl(objects: &[ExportObject], binary: bool) -> Result<Vec<u8>, ExportError> {
    let mut all_tris: Vec<[Point3; 3]> = Vec::new();
    for obj in objects {
        let (verts, tris) = object_mesh(obj)?;
        for tri in tris {
            let p0 = *verts
                .get(tri[0] as usize)
                .ok_or(ExportError::InvalidGeometry)?;
            let p1 = *verts
                .get(tri[1] as usize)
                .ok_or(ExportError::InvalidGeometry)?;
            let p2 = *verts
                .get(tri[2] as usize)
                .ok_or(ExportError::InvalidGeometry)?;
            all_tris.push([p0, p1, p2]);
        }
    }
    if binary {
        let mut buf = Vec::with_capacity(84 + all_tris.len() * 50);
        let mut header = [0u8; 80];
        let tag = b"Narwhal 3D ExportWithOrigin";
        let copy_len = tag.len().min(80);
        if let Some(dst) = header.get_mut(..copy_len) {
            if let Some(src) = tag.get(..copy_len) {
                dst.copy_from_slice(src);
            }
        }
        buf.extend_from_slice(&header);
        let count = u32::try_from(all_tris.len()).map_err(|_| ExportError::LimitExceeded)?;
        buf.extend_from_slice(&count.to_le_bytes());
        for tri in &all_tris {
            let n = facet_normal(tri[0], tri[1], tri[2]);
            for coord in n {
                buf.extend_from_slice(&(coord as f32).to_le_bytes());
            }
            for pt in tri {
                for coord in pt {
                    buf.extend_from_slice(&(*coord as f32).to_le_bytes());
                }
            }
            buf.extend_from_slice(&0u16.to_le_bytes());
        }
        Ok(buf)
    } else {
        let mut out = String::from("solid NarwhalExport\n");
        for tri in &all_tris {
            let n = facet_normal(tri[0], tri[1], tri[2]);
            let _ = writeln!(
                out,
                "  facet normal {} {} {}",
                format_9g(n[0]),
                format_9g(n[1]),
                format_9g(n[2])
            );
            let _ = writeln!(out, "    outer loop");
            for pt in tri {
                let _ = writeln!(
                    out,
                    "      vertex {} {} {}",
                    format_9g(clean_zero(pt[0])),
                    format_9g(clean_zero(pt[1])),
                    format_9g(clean_zero(pt[2]))
                );
            }
            let _ = writeln!(out, "    endloop");
            let _ = writeln!(out, "  endfacet");
        }
        let _ = writeln!(out, "endsolid NarwhalExport");
        Ok(out.into_bytes())
    }
}

fn encode_iges(objects: &[ExportObject], unit: ModelUnit) -> Result<Vec<u8>, ExportError> {
    let mut lines: Vec<String> = Vec::new();
    lines.push(iges_line("Narwhal 3D ExportWithOrigin IGES 5.3", 'S', 1));
    let global = format!(
        "1H,,1H;,9HNarwhal3D,11Hexport.iges,9HNarwhal3D,9HNarwhal3D,32,38,6,308,15,11Hexport.iges,1.0,{},2HMM,1,0.01,15H20260101.000000,1E-6,1000.,9HNarwhal3D,9HNarwhal3D,11,0,15H20260101.000000;",
        unit.iges_unit_flag()
    );
    let mut g_seq = 1usize;
    for chunk in global.as_bytes().chunks(72) {
        let s = std::str::from_utf8(chunk).map_err(|_| ExportError::InvalidGeometry)?;
        lines.push(iges_line(s, 'G', g_seq));
        g_seq += 1;
    }

    let mut d_lines: Vec<String> = Vec::new();
    let mut p_lines: Vec<String> = Vec::new();
    let mut d_seq = 1usize;
    let mut p_seq = 1usize;

    for obj in objects {
        let segments: Vec<(Point3, Point3)> = match &obj.master {
            ExactMaster::Box(b) => {
                let c = b.corners()?;
                vec![
                    (c[0], c[1]),
                    (c[1], c[3]),
                    (c[3], c[2]),
                    (c[2], c[0]),
                    (c[4], c[5]),
                    (c[5], c[7]),
                    (c[7], c[6]),
                    (c[6], c[4]),
                    (c[0], c[4]),
                    (c[1], c[5]),
                    (c[3], c[7]),
                    (c[2], c[6]),
                ]
            }
            ExactMaster::Polyline(pl) => {
                let mut segs = Vec::new();
                for win in pl.points.windows(2) {
                    if let [a, b] = win {
                        segs.push((*a, *b));
                    }
                }
                segs
            }
            ExactMaster::Cylinder(c) => vec![(
                c.frame.origin,
                [
                    c.frame.origin[0] + c.frame.z_axis[0] * c.height,
                    c.frame.origin[1] + c.frame.z_axis[1] * c.height,
                    c.frame.origin[2] + c.frame.z_axis[2] * c.height,
                ],
            )],
            ExactMaster::Sphere(s) => vec![(s.frame.origin, s.frame.origin)],
            ExactMaster::NurbsCurve(c) => {
                let mut segs = Vec::new();
                for win in c.control_points.windows(2) {
                    if let [a, b] = win {
                        segs.push(([a[0], a[1], a[2]], [b[0], b[1], b[2]]));
                    }
                }
                segs
            }
            ExactMaster::MeshOnly { .. } => Vec::new(),
        };

        for (p0, p1) in segments {
            let p_start = p_seq;
            let p_body = format!(
                "110,{},{},{},{},{},{};",
                format_9g(clean_zero(p0[0])),
                format_9g(clean_zero(p0[1])),
                format_9g(clean_zero(p0[2])),
                format_9g(clean_zero(p1[0])),
                format_9g(clean_zero(p1[1])),
                format_9g(clean_zero(p1[2])),
            );
            let mut p_text = format!("{p_body:<64}");
            let _ = write!(p_text, "{d_seq:>8}");
            p_lines.push(format!("{p_text:<72}P{p_seq:>7}"));
            p_seq += 1;

            let d1 = format!(
                "{:>8}{:>8}{:>8}{:>8}{:>8}{:>8}{:>8}{:>8}00000000",
                110, p_start, 0, 1, 0, 0, 0, 0
            );
            let d2 = format!(
                "{:>8}{:>8}{:>8}{:>8}{:>8}{:>8}{:>8}{:>8}{:>8}",
                110, 0, 0, 1, 0, 0, 0, "LINE", 0
            );
            d_lines.push(format!("{d1:<72}D{d_seq:>7}"));
            d_seq += 1;
            d_lines.push(format!("{d2:<72}D{d_seq:>7}"));
            d_seq += 1;
        }
    }

    let s_count = 1usize;
    let g_count = g_seq - 1;
    let d_count = d_lines.len();
    let p_count = p_lines.len();
    lines.extend(d_lines);
    lines.extend(p_lines);
    let term = format!("S{s_count:>7}G{g_count:>7}D{d_count:>7}P{p_count:>7}");
    lines.push(iges_line(&term, 'T', 1));
    Ok(lines.join("\n").into_bytes())
}

fn iges_line(body: &str, section: char, seq: usize) -> String {
    format!("{body:<72}{section}{seq:>7}")
}

fn encode_opennurbs_snapshot(
    objects: &[ExportObject],
    options: &ExportOptions,
) -> Result<Vec<u8>, ExportError> {
    let mut out = String::new();
    let _ = writeln!(out, "{{");
    let _ = writeln!(out, "  \"format\": \"openNURBS-3dm-snapshot\",");
    let _ = writeln!(out, "  \"unit\": \"{}\",", options.unit.step_unit_token());
    let _ = writeln!(out, "  \"save_small\": {},", options.save_small);
    let _ = writeln!(out, "  \"save_textures\": {},", options.save_textures);
    let _ = writeln!(out, "  \"objects\": [");
    for (idx, obj) in objects.iter().enumerate() {
        let comma = if idx + 1 < objects.len() { "," } else { "" };
        let origin = match &obj.master {
            ExactMaster::Box(b) => b.frame.origin,
            ExactMaster::Cylinder(c) => c.frame.origin,
            ExactMaster::Sphere(s) => s.frame.origin,
            ExactMaster::NurbsCurve(c) => c
                .control_points
                .first()
                .map_or([0.0, 0.0, 0.0], |p| [p[0], p[1], p[2]]),
            ExactMaster::Polyline(p) => p.points.first().copied().unwrap_or([0.0, 0.0, 0.0]),
            ExactMaster::MeshOnly { vertices, .. } => {
                vertices.first().copied().unwrap_or([0.0, 0.0, 0.0])
            }
        };
        let _ = writeln!(
            out,
            "    {{\"name\": \"{}\", \"layer\": \"{}\", \"origin\": [{}, {}, {}]}}{comma}",
            sanitize_json_str(&obj.name),
            sanitize_json_str(&obj.layer),
            format_9g(clean_zero(origin[0])),
            format_9g(clean_zero(origin[1])),
            format_9g(clean_zero(origin[2])),
        );
    }
    let _ = writeln!(out, "  ]");
    let _ = writeln!(out, "}}");
    Ok(out.into_bytes())
}

// ---------------------------------------------------------------------------
// Internal math & tessellation helpers
// ---------------------------------------------------------------------------

#[inline]
fn finite3(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

#[inline]
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn norm3(v: [f64; 3]) -> f64 {
    dot3(v, v).sqrt()
}

#[inline]
fn neg3(v: [f64; 3]) -> [f64; 3] {
    [-v[0], -v[1], -v[2]]
}

#[inline]
fn clean_zero(v: f64) -> f64 {
    if v.abs() <= 1.0e-15 {
        0.0
    } else {
        v
    }
}

fn normalize_checked(v: [f64; 3]) -> Option<[f64; 3]> {
    if !finite3(v) {
        return None;
    }
    let len = norm3(v);
    if !len.is_finite() || len <= NORM_EPS {
        return None;
    }
    let out = [v[0] / len, v[1] / len, v[2] / len];
    finite3(out).then_some(out)
}

fn vec3_close(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
    (a[0] - b[0]).abs() <= tol && (a[1] - b[1]).abs() <= tol && (a[2] - b[2]).abs() <= tol
}

fn vec4_close(a: [f64; 4], b: [f64; 4], tol: f64) -> bool {
    (a[0] - b[0]).abs() <= tol
        && (a[1] - b[1]).abs() <= tol
        && (a[2] - b[2]).abs() <= tol
        && (a[3] - b[3]).abs() <= tol
}

fn frames_close(a: &AnalyticFrame, b: &AnalyticFrame, tol: f64) -> bool {
    vec3_close(a.origin, b.origin, tol)
        && vec3_close(a.x_axis, b.x_axis, tol)
        && vec3_close(a.y_axis, b.y_axis, tol)
        && vec3_close(a.z_axis, b.z_axis, tol)
}

fn facet_normal(a: Point3, b: Point3, c: Point3) -> Vec3 {
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    normalize_checked(cross3(ab, ac)).unwrap_or([0.0, 0.0, 0.0])
}

fn sanitize_step_str(s: &str) -> String {
    s.chars()
        .filter(|&c| c.is_ascii() && c != '\'' && c != '\n' && c != '\r')
        .collect()
}

fn sanitize_obj_name(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "object".to_owned()
    } else {
        cleaned
    }
}

fn sanitize_json_str(s: &str) -> String {
    s.chars()
        .filter(|&c| c != '"' && c != '\\' && !c.is_control())
        .collect()
}

fn tessellate_cylinder(
    cyl: &AnalyticCylinder,
    segs: usize,
) -> Result<(Vec<Point3>, Vec<[u32; 3]>), ExportError> {
    let segs = segs.max(3);
    let mut verts = Vec::with_capacity(segs * 2 + 2);
    let mut tris = Vec::with_capacity(segs * 4);
    let bot_center = cyl.frame.origin;
    let top_center = [
        cyl.frame.origin[0] + cyl.frame.z_axis[0] * cyl.height,
        cyl.frame.origin[1] + cyl.frame.z_axis[1] * cyl.height,
        cyl.frame.origin[2] + cyl.frame.z_axis[2] * cyl.height,
    ];
    verts.push(bot_center);
    verts.push(top_center);
    for i in 0..segs {
        let ang = std::f64::consts::TAU * (i as f64) / (segs as f64);
        let (s, c) = ang.dsin_cos();
        let radial = [
            (cyl.frame.x_axis[0] * c + cyl.frame.y_axis[0] * s) * cyl.radius,
            (cyl.frame.x_axis[1] * c + cyl.frame.y_axis[1] * s) * cyl.radius,
            (cyl.frame.x_axis[2] * c + cyl.frame.y_axis[2] * s) * cyl.radius,
        ];
        verts.push([
            bot_center[0] + radial[0],
            bot_center[1] + radial[1],
            bot_center[2] + radial[2],
        ]);
        verts.push([
            top_center[0] + radial[0],
            top_center[1] + radial[1],
            top_center[2] + radial[2],
        ]);
    }
    for i in 0..segs {
        let next = (i + 1) % segs;
        let b0 = (2 + i * 2) as u32;
        let t0 = (3 + i * 2) as u32;
        let b1 = (2 + next * 2) as u32;
        let t1 = (3 + next * 2) as u32;
        tris.push([0, b1, b0]);
        tris.push([1, t0, t1]);
        tris.push([b0, b1, t1]);
        tris.push([b0, t1, t0]);
    }
    Ok((verts, tris))
}

fn tessellate_sphere(
    sphere: &AnalyticSphere,
    lon_segs: usize,
    lat_segs: usize,
) -> Result<(Vec<Point3>, Vec<[u32; 3]>), ExportError> {
    let lon_segs = lon_segs.max(4);
    let lat_segs = lat_segs.max(2);
    let mut verts = Vec::new();
    let mut tris = Vec::new();
    for lat in 0..=lat_segs {
        let phi = std::f64::consts::PI * (lat as f64) / (lat_segs as f64);
        let (sp, cp) = phi.dsin_cos();
        for lon in 0..lon_segs {
            let theta = std::f64::consts::TAU * (lon as f64) / (lon_segs as f64);
            let (st, ct) = theta.dsin_cos();
            let lx = sp * ct * sphere.radius;
            let ly = sp * st * sphere.radius;
            let lz = cp * sphere.radius;
            verts.push([
                sphere.frame.origin[0]
                    + sphere.frame.x_axis[0] * lx
                    + sphere.frame.y_axis[0] * ly
                    + sphere.frame.z_axis[0] * lz,
                sphere.frame.origin[1]
                    + sphere.frame.x_axis[1] * lx
                    + sphere.frame.y_axis[1] * ly
                    + sphere.frame.z_axis[1] * lz,
                sphere.frame.origin[2]
                    + sphere.frame.x_axis[2] * lx
                    + sphere.frame.y_axis[2] * ly
                    + sphere.frame.z_axis[2] * lz,
            ]);
        }
    }
    for lat in 0..lat_segs {
        for lon in 0..lon_segs {
            let next_lon = (lon + 1) % lon_segs;
            let a = (lat * lon_segs + lon) as u32;
            let b = (lat * lon_segs + next_lon) as u32;
            let c = ((lat + 1) * lon_segs + lon) as u32;
            let d = ((lat + 1) * lon_segs + next_lon) as u32;
            tris.push([a, c, d]);
            tris.push([a, d, b]);
        }
    }
    Ok((verts, tris))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rigid_frame_build_verifies_orthonormality_and_right_handedness() {
        let xf = OriginFrameTransform::build(
            [100.0, 50.0, 0.0],
            CPlaneOrientation {
                origin: [10.0, 20.0, 30.0],
                x_axis: [0.0, 2.0, 0.0],
                y_axis: [-3.0, 0.0, 0.0],
                z_axis: [0.0, 0.0, 4.0],
            },
        )
        .expect("orthogonal right-handed CPlane");
        assert!(xf.verify_orthonormal_right_handed(1.0e-12));
        let mapped = xf.transform_point([100.0, 50.0, 0.0]).expect("point");
        assert_eq!(mapped, [0.0, 0.0, 0.0]);
    }

    #[test]
    fn refuses_non_finite_degenerate_non_orthogonal_and_left_handed_inputs() {
        assert_eq!(
            OriginFrameTransform::build([f64::NAN, 0.0, 0.0], CPlaneOrientation::WORLD_TOP),
            Err(ExportError::NonFinite)
        );
        assert_eq!(
            OriginFrameTransform::build(
                [0.0, 0.0, 0.0],
                CPlaneOrientation {
                    origin: [0.0; 3],
                    x_axis: [0.0, 0.0, 0.0],
                    y_axis: [0.0, 1.0, 0.0],
                    z_axis: [0.0, 0.0, 1.0],
                },
            ),
            Err(ExportError::DegenerateCPlane)
        );
        assert_eq!(
            OriginFrameTransform::build(
                [0.0, 0.0, 0.0],
                CPlaneOrientation {
                    origin: [0.0; 3],
                    x_axis: [1.0, 0.0, 0.0],
                    y_axis: [0.5, 1.0, 0.0],
                    z_axis: [0.0, 0.0, 1.0],
                },
            ),
            Err(ExportError::NonOrthogonalCPlane)
        );
        assert_eq!(
            OriginFrameTransform::build(
                [0.0, 0.0, 0.0],
                CPlaneOrientation {
                    origin: [0.0; 3],
                    x_axis: [1.0, 0.0, 0.0],
                    y_axis: [0.0, 1.0, 0.0],
                    z_axis: [0.0, 0.0, -1.0],
                },
            ),
            Err(ExportError::LeftHandedCPlane)
        );
    }
}
