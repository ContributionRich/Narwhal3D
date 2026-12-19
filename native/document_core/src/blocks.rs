// SPDX-License-Identifier: GPL-3.0-or-later

//! Pure-Rust block definition/instance table and in-place `BlockEdit` engine (#985).
//!
//! Uses deterministic ordered maps (`BTreeMap`, `BTreeSet`) and exact 4x4 affine
//! matrix inversion so block definitions, nested instances, base-point shifts,
//! single-Undo commit, `Discard` rollback, and binary serialization are fully
//! deterministic and preserve exact analytic geometry.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Stable 16-byte object identifier. All-zero is invalid.
pub type ObjectId = [u8; 16];
/// Stable 16-byte block definition identifier. All-zero is invalid.
pub type DefinitionId = [u8; 16];
/// Stable 16-byte block member identifier. All-zero is invalid.
pub type MemberId = [u8; 16];

const SERIAL_MAGIC: [u8; 8] = *b"NWBK0001";
const SERIAL_VERSION: u32 = 1;
const DETERMINANT_EPS: f64 = 1e-15;
const AFFINE_ROW_TOL: f64 = 1e-12;
const MAX_SERIAL_RECORDS: usize = 65_536;
const MAX_SERIAL_BYTES: usize = 33_554_432;
const MAX_TEXT_BYTES: usize = 16_384;

fn is_nil(id: &[u8; 16]) -> bool {
    *id == [0u8; 16]
}

fn all_finite(values: &[f64]) -> bool {
    values.iter().all(|v| v.is_finite())
}

fn approx_slice(a: &[f64], b: &[f64], tol: f64) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(x, y)| x.is_finite() && y.is_finite() && (*x - *y).abs() <= tol)
}

fn canonical_f64(v: f64) -> f64 {
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

/// Typed errors returned by block table and `BlockEdit` operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockError {
    InvalidIdentity(&'static str),
    NotFound(&'static str),
    NotBlockInstance,
    LinkedDefinitionReadOnly,
    CycleDetected,
    SingularTransform,
    NonFiniteTransform,
    NonFiniteGeometry,
    DuplicateEntry(&'static str),
    EditSessionActive,
    NoActiveEditSession,
    InvalidOperation(&'static str),
    InvalidData(&'static str),
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIdentity(msg)
            | Self::NotFound(msg)
            | Self::DuplicateEntry(msg)
            | Self::InvalidOperation(msg)
            | Self::InvalidData(msg) => f.write_str(msg),
            Self::NotBlockInstance => f.write_str("selected object is not a block instance"),
            Self::LinkedDefinitionReadOnly => {
                f.write_str("linked block definition is read-only and cannot be edited")
            }
            Self::CycleDetected => {
                f.write_str("block definition cycle detected: cannot insert self or ancestor")
            }
            Self::SingularTransform => f.write_str("block instance transform is singular"),
            Self::NonFiniteTransform => f.write_str("block transform contains non-finite values"),
            Self::NonFiniteGeometry => f.write_str("geometry contains non-finite coordinates"),
            Self::EditSessionActive => f.write_str("a BlockEdit session is already active"),
            Self::NoActiveEditSession => f.write_str("no BlockEdit session is active"),
        }
    }
}

impl std::error::Error for BlockError {}

/// Exact 4x4 row-major affine matrix `[A | t; 0 0 0 1]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mat4 {
    pub rows: [[f64; 4]; 4],
}

impl Mat4 {
    pub const IDENTITY: Self = Self {
        rows: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };

    /// Validates that all entries are finite and the bottom row is affine `[0, 0, 0, 1]`.
    pub fn from_rows(rows: [[f64; 4]; 4]) -> Result<Self, BlockError> {
        let [r0, r1, r2, r3] = rows;
        if !all_finite(&r0) || !all_finite(&r1) || !all_finite(&r2) || !all_finite(&r3) {
            return Err(BlockError::NonFiniteTransform);
        }
        let [b0, b1, b2, b3] = r3;
        if b0.abs() > AFFINE_ROW_TOL
            || b1.abs() > AFFINE_ROW_TOL
            || b2.abs() > AFFINE_ROW_TOL
            || (b3 - 1.0).abs() > AFFINE_ROW_TOL
        {
            return Err(BlockError::InvalidOperation(
                "matrix bottom row must be affine [0, 0, 0, 1]",
            ));
        }
        Ok(Self {
            rows: [r0, r1, r2, [0.0, 0.0, 0.0, 1.0]],
        })
    }

    pub fn translation(t: [f64; 3]) -> Result<Self, BlockError> {
        if !all_finite(&t) {
            return Err(BlockError::NonFiniteTransform);
        }
        let [tx, ty, tz] = t;
        Ok(Self {
            rows: [
                [1.0, 0.0, 0.0, tx],
                [0.0, 1.0, 0.0, ty],
                [0.0, 0.0, 1.0, tz],
                [0.0, 0.0, 0.0, 1.0],
            ],
        })
    }

    pub fn scaling(s: [f64; 3]) -> Result<Self, BlockError> {
        if !all_finite(&s) {
            return Err(BlockError::NonFiniteTransform);
        }
        let [sx, sy, sz] = s;
        Ok(Self {
            rows: [
                [sx, 0.0, 0.0, 0.0],
                [0.0, sy, 0.0, 0.0],
                [0.0, 0.0, sz, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        })
    }

    pub fn rotation_x(radians: f64) -> Result<Self, BlockError> {
        if !radians.is_finite() {
            return Err(BlockError::NonFiniteTransform);
        }
        let (s, c) = radians.sin_cos();
        Ok(Self {
            rows: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, c, -s, 0.0],
                [0.0, s, c, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        })
    }

    pub fn rotation_y(radians: f64) -> Result<Self, BlockError> {
        if !radians.is_finite() {
            return Err(BlockError::NonFiniteTransform);
        }
        let (s, c) = radians.sin_cos();
        Ok(Self {
            rows: [
                [c, 0.0, s, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [-s, 0.0, c, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        })
    }

    pub fn rotation_z(radians: f64) -> Result<Self, BlockError> {
        if !radians.is_finite() {
            return Err(BlockError::NonFiniteTransform);
        }
        let (s, c) = radians.sin_cos();
        Ok(Self {
            rows: [
                [c, -s, 0.0, 0.0],
                [s, c, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        })
    }

    /// Matrix multiplication `self * rhs`.
    pub fn mul(&self, rhs: &Self) -> Result<Self, BlockError> {
        let [a0, a1, a2, _] = self.rows;
        let [b0, b1, b2, b3] = rhs.rows;
        let dot_row = |a: [f64; 4], col_idx: usize| -> Result<f64, BlockError> {
            let [x0, x1, x2, x3] = a;
            let [r0, r1, r2, r3] = [b0, b1, b2, b3];
            let c0 = *r0.get(col_idx).ok_or(BlockError::NonFiniteTransform)?;
            let c1 = *r1.get(col_idx).ok_or(BlockError::NonFiniteTransform)?;
            let c2 = *r2.get(col_idx).ok_or(BlockError::NonFiniteTransform)?;
            let c3 = *r3.get(col_idx).ok_or(BlockError::NonFiniteTransform)?;
            let val = x0 * c0 + x1 * c1 + x2 * c2 + x3 * c3;
            if !val.is_finite() {
                return Err(BlockError::NonFiniteTransform);
            }
            Ok(val)
        };
        let row = |a: [f64; 4]| -> Result<[f64; 4], BlockError> {
            Ok([
                dot_row(a, 0)?,
                dot_row(a, 1)?,
                dot_row(a, 2)?,
                dot_row(a, 3)?,
            ])
        };
        Ok(Self {
            rows: [row(a0)?, row(a1)?, row(a2)?, [0.0, 0.0, 0.0, 1.0]],
        })
    }

    /// Transforms a 3D point `M * [x, y, z, 1]`.
    pub fn transform_point(&self, p: [f64; 3]) -> Result<[f64; 3], BlockError> {
        if !all_finite(&p) {
            return Err(BlockError::NonFiniteGeometry);
        }
        let [px, py, pz] = p;
        let [r0, r1, r2, _] = self.rows;
        let out = [
            r0[0] * px + r0[1] * py + r0[2] * pz + r0[3],
            r1[0] * px + r1[1] * py + r1[2] * pz + r1[3],
            r2[0] * px + r2[1] * py + r2[2] * pz + r2[3],
        ];
        if !all_finite(&out) {
            return Err(BlockError::NonFiniteGeometry);
        }
        Ok(out)
    }

    /// Transforms a 3D direction/axis vector by the 3x3 linear part (no translation).
    pub fn transform_vector(&self, v: [f64; 3]) -> Result<[f64; 3], BlockError> {
        if !all_finite(&v) {
            return Err(BlockError::NonFiniteGeometry);
        }
        let [vx, vy, vz] = v;
        let [r0, r1, r2, _] = self.rows;
        let out = [
            r0[0] * vx + r0[1] * vy + r0[2] * vz,
            r1[0] * vx + r1[1] * vy + r1[2] * vz,
            r2[0] * vx + r2[1] * vy + r2[2] * vz,
        ];
        if !all_finite(&out) {
            return Err(BlockError::NonFiniteGeometry);
        }
        Ok(out)
    }

    /// Exact analytic inversion of the 4x4 affine matrix `[A | t; 0 0 0 1]`.
    pub fn inverse(&self) -> Result<Self, BlockError> {
        let [r0, r1, r2, _] = self.rows;
        let [a00, a01, a02, tx] = r0;
        let [a10, a11, a12, ty] = r1;
        let [a20, a21, a22, tz] = r2;

        let c00 = a11 * a22 - a12 * a21;
        let c01 = -(a10 * a22 - a12 * a20);
        let c02 = a10 * a21 - a11 * a20;

        let c10 = -(a01 * a22 - a02 * a21);
        let c11 = a00 * a22 - a02 * a20;
        let c12 = -(a00 * a21 - a01 * a20);

        let c20 = a01 * a12 - a02 * a11;
        let c21 = -(a00 * a12 - a02 * a10);
        let c22 = a00 * a11 - a01 * a10;

        let det = a00 * c00 + a01 * c01 + a02 * c02;
        if !det.is_finite() || det.abs() <= DETERMINANT_EPS {
            return Err(BlockError::SingularTransform);
        }
        let inv_det = 1.0 / det;

        // Adjugate is transpose of cofactor matrix.
        let i00 = c00 * inv_det;
        let i01 = c10 * inv_det;
        let i02 = c20 * inv_det;
        let i10 = c01 * inv_det;
        let i11 = c11 * inv_det;
        let i12 = c21 * inv_det;
        let i20 = c02 * inv_det;
        let i21 = c12 * inv_det;
        let i22 = c22 * inv_det;

        let itx = -(i00 * tx + i01 * ty + i02 * tz);
        let ity = -(i10 * tx + i11 * ty + i12 * tz);
        let itz = -(i20 * tx + i21 * ty + i22 * tz);

        Self::from_rows([
            [i00, i01, i02, itx],
            [i10, i11, i12, ity],
            [i20, i21, i22, itz],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    pub fn approx_eq(&self, other: &Self, tol: f64) -> bool {
        self.rows
            .iter()
            .zip(other.rows.iter())
            .all(|(a, b)| approx_slice(a, b, tol))
    }
}

/// Exact analytic surface classification (never tessellated).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SurfaceKind {
    Plane = 1,
    Cylinder = 2,
    Sphere = 3,
    Cone = 4,
    Torus = 5,
    NurbsSurface = 6,
}

impl SurfaceKind {
    fn from_tag(tag: u8) -> Result<Self, BlockError> {
        match tag {
            1 => Ok(Self::Plane),
            2 => Ok(Self::Cylinder),
            3 => Ok(Self::Sphere),
            4 => Ok(Self::Cone),
            5 => Ok(Self::Torus),
            6 => Ok(Self::NurbsSurface),
            _ => Err(BlockError::InvalidData("unknown surface kind tag")),
        }
    }
}

/// Exact analytic geometry carriers for block members and model objects.
#[derive(Clone, Debug, PartialEq)]
pub enum ExactGeometry {
    /// Parallelepiped / box defined by origin and 3 edge vectors (6 planar faces).
    Box {
        origin: [f64; 3],
        x_axis: [f64; 3],
        y_axis: [f64; 3],
        z_axis: [f64; 3],
    },
    /// Exact cylinder defined by base center, two base-plane radius vectors, and axis vector.
    /// Surface summary is always `{ Plane: 2, Cylinder: 1 }`.
    Cylinder {
        base_center: [f64; 3],
        x_axis: [f64; 3],
        y_axis: [f64; 3],
        z_axis: [f64; 3],
    },
    /// Exact NURBS / polyline curve represented by its control points.
    Curve {
        degree: u32,
        closed: bool,
        control_points: Vec<[f64; 3]>,
    },
    /// Exact 3D point.
    Point([f64; 3]),
    /// General exact analytic BRep face/vertex summary (never tessellated).
    Brep {
        faces: Vec<SurfaceKind>,
        vertices: Vec<[f64; 3]>,
    },
}

impl ExactGeometry {
    /// Creates an axis-aligned box `[0..dx, 0..dy, 0..dz]` from `origin`.
    pub fn axis_aligned_box(origin: [f64; 3], size: [f64; 3]) -> Result<Self, BlockError> {
        let [dx, dy, dz] = size;
        let geom = Self::Box {
            origin,
            x_axis: [dx, 0.0, 0.0],
            y_axis: [0.0, dy, 0.0],
            z_axis: [0.0, 0.0, dz],
        };
        geom.validate()?;
        Ok(geom)
    }

    /// Creates a Z-aligned cylinder at `base_center` with `radius` and `height`.
    pub fn vertical_cylinder(
        base_center: [f64; 3],
        radius: f64,
        height: f64,
    ) -> Result<Self, BlockError> {
        let geom = Self::Cylinder {
            base_center,
            x_axis: [radius, 0.0, 0.0],
            y_axis: [0.0, radius, 0.0],
            z_axis: [0.0, 0.0, height],
        };
        geom.validate()?;
        Ok(geom)
    }

    pub fn validate(&self) -> Result<(), BlockError> {
        match self {
            Self::Box {
                origin,
                x_axis,
                y_axis,
                z_axis,
            }
            | Self::Cylinder {
                base_center: origin,
                x_axis,
                y_axis,
                z_axis,
            } => {
                if !all_finite(origin)
                    || !all_finite(x_axis)
                    || !all_finite(y_axis)
                    || !all_finite(z_axis)
                {
                    return Err(BlockError::NonFiniteGeometry);
                }
            }
            Self::Curve { control_points, .. } => {
                if control_points.is_empty() {
                    return Err(BlockError::InvalidOperation(
                        "curve must contain at least one control point",
                    ));
                }
                if control_points.len() > MAX_SERIAL_RECORDS {
                    return Err(BlockError::InvalidData(
                        "curve control point count exceeds limit",
                    ));
                }
                if control_points.iter().any(|pt| !all_finite(pt)) {
                    return Err(BlockError::NonFiniteGeometry);
                }
            }
            Self::Point(pt) => {
                if !all_finite(pt) {
                    return Err(BlockError::NonFiniteGeometry);
                }
            }
            Self::Brep { faces, vertices } => {
                if faces.len() > MAX_SERIAL_RECORDS || vertices.len() > MAX_SERIAL_RECORDS {
                    return Err(BlockError::InvalidData(
                        "brep face or vertex count exceeds limit",
                    ));
                }
                if vertices.iter().any(|pt| !all_finite(pt)) {
                    return Err(BlockError::NonFiniteGeometry);
                }
            }
        }
        Ok(())
    }

    /// Transforms this exact geometry by affine matrix `m` without tessellation.
    pub fn transformed(&self, m: &Mat4) -> Result<Self, BlockError> {
        self.validate()?;
        let out = match self {
            Self::Box {
                origin,
                x_axis,
                y_axis,
                z_axis,
            } => Self::Box {
                origin: m.transform_point(*origin)?,
                x_axis: m.transform_vector(*x_axis)?,
                y_axis: m.transform_vector(*y_axis)?,
                z_axis: m.transform_vector(*z_axis)?,
            },
            Self::Cylinder {
                base_center,
                x_axis,
                y_axis,
                z_axis,
            } => Self::Cylinder {
                base_center: m.transform_point(*base_center)?,
                x_axis: m.transform_vector(*x_axis)?,
                y_axis: m.transform_vector(*y_axis)?,
                z_axis: m.transform_vector(*z_axis)?,
            },
            Self::Curve {
                degree,
                closed,
                control_points,
            } => {
                let mut pts = Vec::with_capacity(control_points.len());
                for pt in control_points {
                    pts.push(m.transform_point(*pt)?);
                }
                Self::Curve {
                    degree: *degree,
                    closed: *closed,
                    control_points: pts,
                }
            }
            Self::Point(pt) => Self::Point(m.transform_point(*pt)?),
            Self::Brep { faces, vertices } => {
                let mut verts = Vec::with_capacity(vertices.len());
                for pt in vertices {
                    verts.push(m.transform_point(*pt)?);
                }
                Self::Brep {
                    faces: faces.clone(),
                    vertices: verts,
                }
            }
        };
        out.validate()?;
        Ok(out)
    }

    /// Exact analytic surface counts. Preserved under all affine transforms.
    pub fn surface_counts(&self) -> BTreeMap<SurfaceKind, usize> {
        let mut counts = BTreeMap::new();
        match self {
            Self::Box { .. } => {
                counts.insert(SurfaceKind::Plane, 6);
            }
            Self::Cylinder { .. } => {
                counts.insert(SurfaceKind::Plane, 2);
                counts.insert(SurfaceKind::Cylinder, 1);
            }
            Self::Curve { .. } | Self::Point(_) => {}
            Self::Brep { faces, .. } => {
                for kind in faces {
                    *counts.entry(*kind).or_insert(0) += 1;
                }
            }
        }
        counts
    }

    /// Always `false`: geometry carriers in `BlockDocument` remain exact analytic descriptions.
    pub fn is_tessellated(&self) -> bool {
        false
    }

    /// Characteristic world/local points used for exact geometric comparisons.
    pub fn reference_points(&self) -> Vec<[f64; 3]> {
        let add = |a: [f64; 3], b: [f64; 3]| [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
        match self {
            Self::Box {
                origin,
                x_axis,
                y_axis,
                z_axis,
            } => {
                let p000 = *origin;
                let p100 = add(p000, *x_axis);
                let p010 = add(p000, *y_axis);
                let p110 = add(p100, *y_axis);
                let p001 = add(p000, *z_axis);
                let p101 = add(p100, *z_axis);
                let p011 = add(p010, *z_axis);
                let p111 = add(p110, *z_axis);
                vec![p000, p100, p010, p110, p001, p101, p011, p111]
            }
            Self::Cylinder {
                base_center,
                x_axis,
                y_axis,
                z_axis,
            } => {
                let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
                let top_center = add(*base_center, *z_axis);
                vec![
                    *base_center,
                    add(*base_center, *x_axis),
                    sub(*base_center, *x_axis),
                    add(*base_center, *y_axis),
                    sub(*base_center, *y_axis),
                    top_center,
                    add(top_center, *x_axis),
                    sub(top_center, *x_axis),
                    add(top_center, *y_axis),
                    sub(top_center, *y_axis),
                ]
            }
            Self::Curve { control_points, .. } => control_points.clone(),
            Self::Point(pt) => vec![*pt],
            Self::Brep { vertices, .. } => vertices.clone(),
        }
    }

    /// Compares two exact geometries within coordinate tolerance `tol`.
    pub fn approx_eq(&self, other: &Self, tol: f64) -> bool {
        match (self, other) {
            (
                Self::Box {
                    origin: o1,
                    x_axis: x1,
                    y_axis: y1,
                    z_axis: z1,
                },
                Self::Box {
                    origin: o2,
                    x_axis: x2,
                    y_axis: y2,
                    z_axis: z2,
                },
            )
            | (
                Self::Cylinder {
                    base_center: o1,
                    x_axis: x1,
                    y_axis: y1,
                    z_axis: z1,
                },
                Self::Cylinder {
                    base_center: o2,
                    x_axis: x2,
                    y_axis: y2,
                    z_axis: z2,
                },
            ) => {
                approx_slice(o1, o2, tol)
                    && approx_slice(x1, x2, tol)
                    && approx_slice(y1, y2, tol)
                    && approx_slice(z1, z2, tol)
            }
            (
                Self::Curve {
                    degree: d1,
                    closed: c1,
                    control_points: p1,
                },
                Self::Curve {
                    degree: d2,
                    closed: c2,
                    control_points: p2,
                },
            ) => {
                d1 == d2
                    && c1 == c2
                    && p1.len() == p2.len()
                    && p1
                        .iter()
                        .zip(p2.iter())
                        .all(|(a, b)| approx_slice(a, b, tol))
            }
            (Self::Point(a), Self::Point(b)) => approx_slice(a, b, tol),
            (
                Self::Brep {
                    faces: f1,
                    vertices: v1,
                },
                Self::Brep {
                    faces: f2,
                    vertices: v2,
                },
            ) => {
                f1 == f2
                    && v1.len() == v2.len()
                    && v1
                        .iter()
                        .zip(v2.iter())
                        .all(|(a, b)| approx_slice(a, b, tol))
            }
            _ => false,
        }
    }
}

/// Content stored by one member of a block definition (in definition space).
#[derive(Clone, Debug, PartialEq)]
pub enum MemberContent {
    Geometry(ExactGeometry),
    Instance {
        definition_id: DefinitionId,
        transform: Mat4,
    },
}

impl MemberContent {
    fn transformed(&self, m: &Mat4) -> Result<Self, BlockError> {
        match self {
            Self::Geometry(g) => Ok(Self::Geometry(g.transformed(m)?)),
            Self::Instance {
                definition_id,
                transform,
            } => Ok(Self::Instance {
                definition_id: *definition_id,
                transform: m.mul(transform)?,
            }),
        }
    }
}

/// One named member inside a block definition.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockMember {
    pub id: MemberId,
    pub name: String,
    pub content: MemberContent,
}

/// A reusable block definition in the document table.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockDefinition {
    pub id: DefinitionId,
    pub name: String,
    pub linked: bool,
    pub members: BTreeMap<MemberId, BlockMember>,
}

/// Top-level model object content.
#[derive(Clone, Debug, PartialEq)]
pub enum ModelObjectKind {
    Geometry(ExactGeometry),
    Instance {
        definition_id: DefinitionId,
        transform: Mat4,
    },
}

/// One top-level object in the model.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelObject {
    pub id: ObjectId,
    pub name: String,
    pub locked: bool,
    pub dimmed: bool,
    pub kind: ModelObjectKind,
}

/// Edit-mode preview information returned by `begin_block_edit`.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockEditView {
    pub edited_instance_id: ObjectId,
    pub edited_definition_id: DefinitionId,
    pub instance_transform: Mat4,
    pub world_members: Vec<(MemberId, MemberContent)>,
    pub locked_dimmed_object_ids: Vec<ObjectId>,
}

/// Summary of one committed `Save` operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockEditCommitSummary {
    pub edited_instance_id: ObjectId,
    pub edited_definition_id: DefinitionId,
    pub member_count: usize,
    pub updated_instance_count: usize,
    pub undo_depth: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct DocumentSnapshot {
    definitions: BTreeMap<DefinitionId, BlockDefinition>,
    objects: BTreeMap<ObjectId, ModelObject>,
    next_id_counter: u64,
}

#[derive(Clone, Debug)]
struct BlockEditState {
    edited_instance_id: ObjectId,
    edited_definition_id: DefinitionId,
    current_instance_transform: Mat4,
    accumulated_base_shift: Mat4,
    working_members: BTreeMap<MemberId, BlockMember>,
    added_object_ids: BTreeSet<ObjectId>,
    removed_to_model: Vec<(ObjectId, ModelObject)>,
    original_object_states: BTreeMap<ObjectId, (bool, bool)>,
    next_id_counter: u64,
    pre_edit_snapshot: DocumentSnapshot,
}

/// Deterministic document model holding block definitions, model objects,
/// single-step Undo/Redo history, and an optional active in-place `BlockEdit` session.
#[derive(Clone, Debug)]
pub struct BlockDocument {
    definitions: BTreeMap<DefinitionId, BlockDefinition>,
    objects: BTreeMap<ObjectId, ModelObject>,
    undo_stack: Vec<DocumentSnapshot>,
    redo_stack: Vec<DocumentSnapshot>,
    active_edit: Option<BlockEditState>,
    next_id_counter: u64,
}

impl Default for BlockDocument {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockDocument {
    pub fn new() -> Self {
        Self {
            definitions: BTreeMap::new(),
            objects: BTreeMap::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            active_edit: None,
            next_id_counter: 1,
        }
    }

    pub fn is_editing(&self) -> bool {
        self.active_edit.is_some()
    }

    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn redo_depth(&self) -> usize {
        self.redo_stack.len()
    }

    pub fn definitions(&self) -> &BTreeMap<DefinitionId, BlockDefinition> {
        &self.definitions
    }

    pub fn definition(&self, id: &DefinitionId) -> Option<&BlockDefinition> {
        self.definitions.get(id)
    }

    pub fn objects(&self) -> &BTreeMap<ObjectId, ModelObject> {
        &self.objects
    }

    pub fn object(&self, id: &ObjectId) -> Option<&ModelObject> {
        self.objects.get(id)
    }

    /// Adds an empty block definition.
    pub fn add_definition(
        &mut self,
        id: DefinitionId,
        name: impl Into<String>,
        linked: bool,
    ) -> Result<(), BlockError> {
        if self.active_edit.is_some() {
            return Err(BlockError::EditSessionActive);
        }
        if is_nil(&id) {
            return Err(BlockError::InvalidIdentity("definition id must not be nil"));
        }
        let name = name.into();
        if name.len() > MAX_TEXT_BYTES {
            return Err(BlockError::InvalidData("definition name exceeds limit"));
        }
        if self.definitions.len() >= MAX_SERIAL_RECORDS {
            return Err(BlockError::InvalidData("definition count exceeds limit"));
        }
        if self.definitions.contains_key(&id) {
            return Err(BlockError::DuplicateEntry("duplicate definition id"));
        }
        self.definitions.insert(
            id,
            BlockDefinition {
                id,
                name,
                linked,
                members: BTreeMap::new(),
            },
        );
        self.undo_stack.clear();
        self.redo_stack.clear();
        Ok(())
    }

    /// Adds a member directly to an existing block definition (setup / non-edit path).
    pub fn add_definition_member(
        &mut self,
        def_id: DefinitionId,
        member_id: MemberId,
        name: impl Into<String>,
        content: MemberContent,
    ) -> Result<(), BlockError> {
        if self.active_edit.is_some() {
            return Err(BlockError::EditSessionActive);
        }
        if is_nil(&member_id) {
            return Err(BlockError::InvalidIdentity("member id must not be nil"));
        }
        let name = name.into();
        if name.len() > MAX_TEXT_BYTES {
            return Err(BlockError::InvalidData("member name exceeds limit"));
        }
        if !self.definitions.contains_key(&def_id) {
            return Err(BlockError::NotFound("block definition not found"));
        }
        let normalized_content = match content {
            MemberContent::Geometry(g) => {
                g.validate()?;
                MemberContent::Geometry(g)
            }
            MemberContent::Instance {
                definition_id: child_def,
                transform,
            } => {
                let norm = Mat4::from_rows(transform.rows)?;
                if !self.definitions.contains_key(&child_def) {
                    return Err(BlockError::NotFound("nested block definition not found"));
                }
                if self.definition_reaches(child_def, def_id, None) {
                    return Err(BlockError::CycleDetected);
                }
                MemberContent::Instance {
                    definition_id: child_def,
                    transform: norm,
                }
            }
        };
        let def = self
            .definitions
            .get_mut(&def_id)
            .ok_or(BlockError::NotFound("block definition not found"))?;
        if def.members.len() >= MAX_SERIAL_RECORDS {
            return Err(BlockError::InvalidData("member count exceeds limit"));
        }
        if def.members.contains_key(&member_id) {
            return Err(BlockError::DuplicateEntry("duplicate member id"));
        }
        def.members.insert(
            member_id,
            BlockMember {
                id: member_id,
                name,
                content: normalized_content,
            },
        );
        self.undo_stack.clear();
        self.redo_stack.clear();
        Ok(())
    }

    /// Adds a top-level model object (geometry or block instance).
    pub fn add_model_object(
        &mut self,
        id: ObjectId,
        name: impl Into<String>,
        kind: ModelObjectKind,
    ) -> Result<(), BlockError> {
        if self.active_edit.is_some() {
            return Err(BlockError::EditSessionActive);
        }
        if is_nil(&id) {
            return Err(BlockError::InvalidIdentity("object id must not be nil"));
        }
        let name = name.into();
        if name.len() > MAX_TEXT_BYTES {
            return Err(BlockError::InvalidData("object name exceeds limit"));
        }
        if self.objects.len() >= MAX_SERIAL_RECORDS {
            return Err(BlockError::InvalidData("object count exceeds limit"));
        }
        if self.objects.contains_key(&id) {
            return Err(BlockError::DuplicateEntry("duplicate object id"));
        }
        let normalized_kind = match kind {
            ModelObjectKind::Geometry(g) => {
                g.validate()?;
                ModelObjectKind::Geometry(g)
            }
            ModelObjectKind::Instance {
                definition_id,
                transform,
            } => {
                let norm = Mat4::from_rows(transform.rows)?;
                if !self.definitions.contains_key(&definition_id) {
                    return Err(BlockError::NotFound("block definition not found"));
                }
                ModelObjectKind::Instance {
                    definition_id,
                    transform: norm,
                }
            }
        };
        self.objects.insert(
            id,
            ModelObject {
                id,
                name,
                locked: false,
                dimmed: false,
                kind: normalized_kind,
            },
        );
        self.undo_stack.clear();
        self.redo_stack.clear();
        Ok(())
    }

    fn definition_reaches(
        &self,
        start_def: DefinitionId,
        target_def: DefinitionId,
        override_members: Option<(DefinitionId, &BTreeMap<MemberId, BlockMember>)>,
    ) -> bool {
        if start_def == target_def {
            return true;
        }
        let mut stack = vec![start_def];
        let mut visited = BTreeSet::new();
        while let Some(cur) = stack.pop() {
            if !visited.insert(cur) {
                continue;
            }
            let members_iter: Box<dyn Iterator<Item = &BlockMember>> = match override_members {
                Some((ov_id, ov_map)) if cur == ov_id => Box::new(ov_map.values()),
                _ => match self.definitions.get(&cur) {
                    Some(def) => Box::new(def.members.values()),
                    None => continue,
                },
            };
            for member in members_iter {
                if let MemberContent::Instance { definition_id, .. } = member.content {
                    if definition_id == target_def {
                        return true;
                    }
                    if !visited.contains(&definition_id) {
                        stack.push(definition_id);
                    }
                }
            }
        }
        false
    }

    fn allocate_free_id(
        counter: &mut u64,
        tag: u8,
        mut is_used: impl FnMut(&[u8; 16]) -> bool,
    ) -> Result<[u8; 16], BlockError> {
        loop {
            let seq = *counter;
            *counter = counter
                .checked_add(1)
                .ok_or(BlockError::InvalidOperation("id counter exhausted"))?;
            let mut id = [0u8; 16];
            id[0] = b'N';
            id[1] = b'W';
            id[2] = tag;
            id[3] = 1;
            let bytes = seq.to_le_bytes();
            id[8..16].copy_from_slice(&bytes);
            if !is_used(&id) {
                return Ok(id);
            }
        }
    }

    /// Enters in-place `BlockEdit` mode on `picked_object_id`.
    ///
    /// Returns `Err(BlockError::NotBlockInstance)` if the picked object is not an instance,
    /// and `Err(BlockError::LinkedDefinitionReadOnly)` if its definition is linked.
    pub fn begin_block_edit(
        &mut self,
        picked_object_id: ObjectId,
    ) -> Result<BlockEditView, BlockError> {
        if self.active_edit.is_some() {
            return Err(BlockError::EditSessionActive);
        }
        let picked = self
            .objects
            .get(&picked_object_id)
            .ok_or(BlockError::NotFound("picked object not found"))?;
        let (definition_id, instance_transform) = match picked.kind {
            ModelObjectKind::Instance {
                definition_id,
                transform,
            } => (definition_id, transform),
            ModelObjectKind::Geometry(_) => return Err(BlockError::NotBlockInstance),
        };
        // Verify non-singular transform before entering edit mode.
        instance_transform.inverse()?;
        let def = self
            .definitions
            .get(&definition_id)
            .ok_or(BlockError::NotFound("block definition not found"))?;
        if def.linked {
            return Err(BlockError::LinkedDefinitionReadOnly);
        }

        let pre_edit_snapshot = DocumentSnapshot {
            definitions: self.definitions.clone(),
            objects: self.objects.clone(),
            next_id_counter: self.next_id_counter,
        };
        let working_members = def.members.clone();

        let mut world_members = Vec::with_capacity(working_members.len());
        for (member_id, member) in &working_members {
            world_members.push((*member_id, member.content.transformed(&instance_transform)?));
        }

        let mut original_object_states = BTreeMap::new();
        let mut locked_dimmed_object_ids = Vec::new();
        for (obj_id, obj) in &mut self.objects {
            original_object_states.insert(*obj_id, (obj.locked, obj.dimmed));
            if *obj_id != picked_object_id {
                obj.locked = true;
                obj.dimmed = true;
                locked_dimmed_object_ids.push(*obj_id);
            }
        }

        self.active_edit = Some(BlockEditState {
            edited_instance_id: picked_object_id,
            edited_definition_id: definition_id,
            current_instance_transform: instance_transform,
            accumulated_base_shift: Mat4::IDENTITY,
            working_members,
            added_object_ids: BTreeSet::new(),
            removed_to_model: Vec::new(),
            original_object_states,
            next_id_counter: self.next_id_counter,
            pre_edit_snapshot,
        });

        Ok(BlockEditView {
            edited_instance_id: picked_object_id,
            edited_definition_id: definition_id,
            instance_transform,
            world_members,
            locked_dimmed_object_ids,
        })
    }

    /// Returns the working members mapped to world space at the active instance's transform.
    pub fn active_edit_world_members(&self) -> Result<Vec<(MemberId, MemberContent)>, BlockError> {
        let state = self
            .active_edit
            .as_ref()
            .ok_or(BlockError::NoActiveEditSession)?;
        let mut out = Vec::with_capacity(state.working_members.len());
        for (id, member) in &state.working_members {
            out.push((
                *id,
                member
                    .content
                    .transformed(&state.current_instance_transform)?,
            ));
        }
        Ok(out)
    }

    /// Returns the active working members in definition space (if editing).
    pub fn active_edit_definition_members(&self) -> Option<&BTreeMap<MemberId, BlockMember>> {
        self.active_edit.as_ref().map(|s| &s.working_members)
    }

    /// Returns the current transform of the edited instance (including any staged BasePoint shift).
    pub fn active_edit_instance_transform(&self) -> Option<Mat4> {
        self.active_edit
            .as_ref()
            .map(|s| s.current_instance_transform)
    }

    /// `EditMember`: maps `edited_world_geometry` from world space back into definition
    /// space via `inverse(picked_instance.transform)`.
    pub fn edit_member(
        &mut self,
        member_id: MemberId,
        edited_world_geometry: ExactGeometry,
    ) -> Result<(), BlockError> {
        edited_world_geometry.validate()?;
        let state = self
            .active_edit
            .as_mut()
            .ok_or(BlockError::NoActiveEditSession)?;
        let inv = state.current_instance_transform.inverse()?;
        let member = state
            .working_members
            .get_mut(&member_id)
            .ok_or(BlockError::NotFound(
                "member not found in edited definition",
            ))?;
        if !matches!(member.content, MemberContent::Geometry(_)) {
            return Err(BlockError::InvalidOperation(
                "EditMember requires a geometry member",
            ));
        }
        let def_geom = edited_world_geometry.transformed(&inv)?;
        member.content = MemberContent::Geometry(def_geom);
        Ok(())
    }

    /// `Add`: moves a model object into the edited definition, mapped into definition
    /// space by `inverse(current_instance_transform)`. Refuses direct and transitive cycles.
    pub fn add_object(&mut self, model_object_id: ObjectId) -> Result<MemberId, BlockError> {
        let (edited_instance_id, edited_def_id, current_xform) = {
            let state = self
                .active_edit
                .as_ref()
                .ok_or(BlockError::NoActiveEditSession)?;
            if model_object_id == state.edited_instance_id {
                return Err(BlockError::CycleDetected);
            }
            if state.added_object_ids.contains(&model_object_id) {
                return Err(BlockError::DuplicateEntry(
                    "object is already staged for addition",
                ));
            }
            (
                state.edited_instance_id,
                state.edited_definition_id,
                state.current_instance_transform,
            )
        };
        let _ = edited_instance_id;

        let obj = self
            .objects
            .get(&model_object_id)
            .ok_or(BlockError::NotFound("model object to add not found"))?
            .clone();

        if let ModelObjectKind::Instance { definition_id, .. } = &obj.kind {
            let working_members_ref = &self
                .active_edit
                .as_ref()
                .ok_or(BlockError::NoActiveEditSession)?
                .working_members;
            if *definition_id == edited_def_id
                || self.definition_reaches(
                    *definition_id,
                    edited_def_id,
                    Some((edited_def_id, working_members_ref)),
                )
            {
                return Err(BlockError::CycleDetected);
            }
        }

        let inv = current_xform.inverse()?;
        let def_content = match obj.kind {
            ModelObjectKind::Geometry(g) => MemberContent::Geometry(g.transformed(&inv)?),
            ModelObjectKind::Instance {
                definition_id,
                transform,
            } => MemberContent::Instance {
                definition_id,
                transform: inv.mul(&transform)?,
            },
        };

        let state = self
            .active_edit
            .as_mut()
            .ok_or(BlockError::NoActiveEditSession)?;
        if state.working_members.len() >= MAX_SERIAL_RECORDS {
            return Err(BlockError::InvalidData("member count exceeds limit"));
        }
        let pre_members = &state.pre_edit_snapshot.definitions;
        let edited_def = state.edited_definition_id;
        let new_member_id = Self::allocate_free_id(&mut state.next_id_counter, b'M', |cand| {
            state.working_members.contains_key(cand)
                || pre_members
                    .get(&edited_def)
                    .is_some_and(|d| d.members.contains_key(cand))
        })?;
        state.working_members.insert(
            new_member_id,
            BlockMember {
                id: new_member_id,
                name: obj.name,
                content: def_content,
            },
        );
        state.added_object_ids.insert(model_object_id);
        Ok(new_member_id)
    }

    /// `Remove`: removes a member from the edited definition and places it into the
    /// model at `current_instance_transform * member`.
    pub fn remove_member(&mut self, member_id: MemberId) -> Result<ObjectId, BlockError> {
        let existing_objects = &self.objects;
        let state = self
            .active_edit
            .as_mut()
            .ok_or(BlockError::NoActiveEditSession)?;
        let member = state
            .working_members
            .get(&member_id)
            .ok_or(BlockError::NotFound(
                "member not found in edited definition",
            ))?
            .clone();
        let world_kind = match member
            .content
            .transformed(&state.current_instance_transform)?
        {
            MemberContent::Geometry(g) => ModelObjectKind::Geometry(g),
            MemberContent::Instance {
                definition_id,
                transform,
            } => ModelObjectKind::Instance {
                definition_id,
                transform,
            },
        };
        let new_object_id = Self::allocate_free_id(&mut state.next_id_counter, b'O', |cand| {
            existing_objects.contains_key(cand)
                || state.removed_to_model.iter().any(|(id, _)| id == cand)
        })?;
        state.working_members.remove(&member_id);
        state.removed_to_model.push((
            new_object_id,
            ModelObject {
                id: new_object_id,
                name: member.name,
                locked: false,
                dimmed: false,
                kind: world_kind,
            },
        ));
        Ok(new_object_id)
    }

    /// `BasePoint`: sets a new base point in world space by shifting every definition
    /// member by `T(-delta_def)` and compensating every instance transform by
    /// `instance_xform * T(+delta_def)` so every instance's world geometry remains invariant.
    pub fn set_base_point(&mut self, new_base_world: [f64; 3]) -> Result<(), BlockError> {
        if !all_finite(&new_base_world) {
            return Err(BlockError::NonFiniteGeometry);
        }
        let state = self
            .active_edit
            .as_mut()
            .ok_or(BlockError::NoActiveEditSession)?;
        let inv = state.current_instance_transform.inverse()?;
        let delta_def = inv.transform_point(new_base_world)?;
        let t_neg = Mat4::translation([-delta_def[0], -delta_def[1], -delta_def[2]])?;
        let t_pos = Mat4::translation(delta_def)?;

        let mut shifted_members = BTreeMap::new();
        for (id, member) in &state.working_members {
            shifted_members.insert(
                *id,
                BlockMember {
                    id: member.id,
                    name: member.name.clone(),
                    content: member.content.transformed(&t_neg)?,
                },
            );
        }

        let next_instance_xform = state.current_instance_transform.mul(&t_pos)?;
        let next_base_shift = state.accumulated_base_shift.mul(&t_pos)?;

        state.working_members = shifted_members;
        state.current_instance_transform = next_instance_xform;
        state.accumulated_base_shift = next_base_shift;
        Ok(())
    }

    /// `Save`: commits all staged changes in ONE Undo step and updates every instance.
    pub fn save_block_edit(&mut self) -> Result<BlockEditCommitSummary, BlockError> {
        let (top_updates, nested_updates, final_object_count, final_member_count) = {
            let state = self
                .active_edit
                .as_ref()
                .ok_or(BlockError::NoActiveEditSession)?;
            if state.working_members.len() > MAX_SERIAL_RECORDS {
                return Err(BlockError::InvalidData("member count exceeds limit"));
            }
            let obj_count = self
                .objects
                .len()
                .saturating_sub(state.added_object_ids.len())
                .checked_add(state.removed_to_model.len())
                .ok_or(BlockError::InvalidData("object count overflow"))?;
            if obj_count > MAX_SERIAL_RECORDS {
                return Err(BlockError::InvalidData("object count exceeds limit"));
            }
            // Validate all instance compensations before mutating any committed state.
            let mut top_updates = Vec::new();
            for (obj_id, obj) in &self.objects {
                if state.added_object_ids.contains(obj_id) {
                    continue;
                }
                if let ModelObjectKind::Instance {
                    definition_id,
                    transform,
                } = obj.kind
                {
                    if definition_id == state.edited_definition_id {
                        let updated = transform.mul(&state.accumulated_base_shift)?;
                        top_updates.push((*obj_id, updated));
                    }
                }
            }
            let mut nested_updates = Vec::new();
            for (def_id, def) in &self.definitions {
                if *def_id == state.edited_definition_id {
                    continue;
                }
                for (member_id, member) in &def.members {
                    if let MemberContent::Instance {
                        definition_id,
                        transform,
                    } = member.content
                    {
                        if definition_id == state.edited_definition_id {
                            let updated = transform.mul(&state.accumulated_base_shift)?;
                            nested_updates.push((*def_id, *member_id, updated));
                        }
                    }
                }
            }
            (
                top_updates,
                nested_updates,
                obj_count,
                state.working_members.len(),
            )
        };
        let _ = final_object_count;

        let state = self
            .active_edit
            .take()
            .ok_or(BlockError::NoActiveEditSession)?;

        // Restore original lock/dim flags for retained objects.
        for (obj_id, (orig_locked, orig_dimmed)) in &state.original_object_states {
            if let Some(obj) = self.objects.get_mut(obj_id) {
                obj.locked = *orig_locked;
                obj.dimmed = *orig_dimmed;
            }
        }

        // Remove objects moved into the definition.
        for added_id in &state.added_object_ids {
            self.objects.remove(added_id);
        }

        // Insert members removed out to model space.
        for (new_id, model_obj) in state.removed_to_model {
            self.objects.insert(new_id, model_obj);
        }

        if let Some(def) = self.definitions.get_mut(&state.edited_definition_id) {
            def.members = state.working_members;
        }

        let updated_instance_count = top_updates.len() + nested_updates.len();
        for (obj_id, new_xform) in top_updates {
            if let Some(obj) = self.objects.get_mut(&obj_id) {
                if let ModelObjectKind::Instance { transform, .. } = &mut obj.kind {
                    *transform = new_xform;
                }
            }
        }
        for (def_id, member_id, new_xform) in nested_updates {
            if let Some(def) = self.definitions.get_mut(&def_id) {
                if let Some(member) = def.members.get_mut(&member_id) {
                    if let MemberContent::Instance { transform, .. } = &mut member.content {
                        *transform = new_xform;
                    }
                }
            }
        }

        self.next_id_counter = state.next_id_counter;
        self.undo_stack.push(state.pre_edit_snapshot);
        self.redo_stack.clear();

        Ok(BlockEditCommitSummary {
            edited_instance_id: state.edited_instance_id,
            edited_definition_id: state.edited_definition_id,
            member_count: final_member_count,
            updated_instance_count,
            undo_depth: self.undo_stack.len(),
        })
    }

    /// `Discard`: restores the exact pre-edit document state and creates NO Undo record.
    pub fn discard_block_edit(&mut self) -> Result<(), BlockError> {
        let state = self
            .active_edit
            .take()
            .ok_or(BlockError::NoActiveEditSession)?;
        self.definitions = state.pre_edit_snapshot.definitions;
        self.objects = state.pre_edit_snapshot.objects;
        self.next_id_counter = state.pre_edit_snapshot.next_id_counter;
        Ok(())
    }

    /// Undoes the last committed `BlockEdit` in a single step.
    pub fn undo(&mut self) -> Result<bool, BlockError> {
        if self.active_edit.is_some() {
            return Err(BlockError::EditSessionActive);
        }
        let Some(prev) = self.undo_stack.pop() else {
            return Ok(false);
        };
        let current = DocumentSnapshot {
            definitions: std::mem::replace(&mut self.definitions, prev.definitions),
            objects: std::mem::replace(&mut self.objects, prev.objects),
            next_id_counter: std::mem::replace(&mut self.next_id_counter, prev.next_id_counter),
        };
        self.redo_stack.push(current);
        Ok(true)
    }

    /// Redoes the last undone `BlockEdit` in a single step.
    pub fn redo(&mut self) -> Result<bool, BlockError> {
        if self.active_edit.is_some() {
            return Err(BlockError::EditSessionActive);
        }
        let Some(next) = self.redo_stack.pop() else {
            return Ok(false);
        };
        let current = DocumentSnapshot {
            definitions: std::mem::replace(&mut self.definitions, next.definitions),
            objects: std::mem::replace(&mut self.objects, next.objects),
            next_id_counter: std::mem::replace(&mut self.next_id_counter, next.next_id_counter),
        };
        self.undo_stack.push(current);
        Ok(true)
    }

    /// Resolves all leaf geometries of a top-level block instance into world space,
    /// flattening any nested instances deterministically with an explicit stack and
    /// bounded occurrence budget.
    pub fn resolve_instance_world_geometry(
        &self,
        instance_id: &ObjectId,
    ) -> Result<Vec<(Vec<MemberId>, ExactGeometry)>, BlockError> {
        let obj = self
            .objects
            .get(instance_id)
            .ok_or(BlockError::NotFound("instance not found"))?;
        let (root_def_id, root_xform) = match obj.kind {
            ModelObjectKind::Instance {
                definition_id,
                transform,
            } => (definition_id, transform),
            ModelObjectKind::Geometry(_) => return Err(BlockError::NotBlockInstance),
        };
        enum Frame<'a> {
            Enter(DefinitionId, Mat4),
            Leave(DefinitionId),
            Emit(&'a BlockMember, Mat4),
        }
        let mut out = Vec::new();
        let mut path = Vec::new();
        let mut active = BTreeSet::new();
        let mut stack = vec![Frame::Enter(root_def_id, root_xform)];
        while let Some(frame) = stack.pop() {
            match frame {
                Frame::Enter(def_id, acc) => {
                    if !active.insert(def_id) {
                        return Err(BlockError::CycleDetected);
                    }
                    let def = self
                        .definitions
                        .get(&def_id)
                        .ok_or(BlockError::NotFound("block definition not found"))?;
                    stack.push(Frame::Leave(def_id));
                    for member in def.members.values().rev() {
                        stack.push(Frame::Emit(member, acc));
                    }
                }
                Frame::Leave(def_id) => {
                    active.remove(&def_id);
                    path.pop();
                }
                Frame::Emit(member, acc) => {
                    if out.len() >= MAX_SERIAL_RECORDS {
                        return Err(BlockError::InvalidData(
                            "expanded instance exceeds occurrence limit",
                        ));
                    }
                    match &member.content {
                        MemberContent::Geometry(g) => {
                            let mut full_path = path.clone();
                            full_path.push(member.id);
                            out.push((full_path, g.transformed(&acc)?));
                        }
                        MemberContent::Instance {
                            definition_id,
                            transform,
                        } => {
                            let combined = acc.mul(transform)?;
                            path.push(member.id);
                            stack.push(Frame::Enter(*definition_id, combined));
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    /// Deterministic canonical serialization of the committed document state.
    pub fn serialize(&self) -> Result<Vec<u8>, BlockError> {
        let (defs, objs, counter) = match &self.active_edit {
            Some(state) => (
                &state.pre_edit_snapshot.definitions,
                &state.pre_edit_snapshot.objects,
                state.pre_edit_snapshot.next_id_counter,
            ),
            None => (&self.definitions, &self.objects, self.next_id_counter),
        };
        if defs.len() > MAX_SERIAL_RECORDS || objs.len() > MAX_SERIAL_RECORDS {
            return Err(BlockError::InvalidData("document table exceeds limit"));
        }

        let mut out = Vec::new();
        out.extend_from_slice(&SERIAL_MAGIC);
        out.extend_from_slice(&SERIAL_VERSION.to_le_bytes());
        out.extend_from_slice(&counter.to_le_bytes());

        write_u32(&mut out, defs.len() as u32);
        for (def_id, def) in defs {
            if def.name.len() > MAX_TEXT_BYTES || def.members.len() > MAX_SERIAL_RECORDS {
                return Err(BlockError::InvalidData("definition exceeds format limits"));
            }
            out.extend_from_slice(def_id);
            write_str(&mut out, &def.name);
            out.push(u8::from(def.linked));
            write_u32(&mut out, def.members.len() as u32);
            for (member_id, member) in &def.members {
                if member.name.len() > MAX_TEXT_BYTES {
                    return Err(BlockError::InvalidData("member name exceeds limit"));
                }
                out.extend_from_slice(member_id);
                write_str(&mut out, &member.name);
                match &member.content {
                    MemberContent::Geometry(g) => {
                        g.validate()?;
                        out.push(1);
                        write_geometry(&mut out, g);
                    }
                    MemberContent::Instance {
                        definition_id,
                        transform,
                    } => {
                        out.push(2);
                        out.extend_from_slice(definition_id);
                        write_mat4(&mut out, transform);
                    }
                }
            }
        }

        write_u32(&mut out, objs.len() as u32);
        for (obj_id, obj) in objs {
            if obj.name.len() > MAX_TEXT_BYTES {
                return Err(BlockError::InvalidData("object name exceeds limit"));
            }
            out.extend_from_slice(obj_id);
            write_str(&mut out, &obj.name);
            out.push(u8::from(obj.locked));
            out.push(u8::from(obj.dimmed));
            match &obj.kind {
                ModelObjectKind::Geometry(g) => {
                    g.validate()?;
                    out.push(1);
                    write_geometry(&mut out, g);
                }
                ModelObjectKind::Instance {
                    definition_id,
                    transform,
                } => {
                    out.push(2);
                    out.extend_from_slice(definition_id);
                    write_mat4(&mut out, transform);
                }
            }
        }
        if out.len() > MAX_SERIAL_BYTES {
            return Err(BlockError::InvalidData("serialized document exceeds limit"));
        }
        Ok(out)
    }

    /// Deserializes a document produced by [`BlockDocument::serialize`].
    pub fn deserialize(bytes: &[u8]) -> Result<Self, BlockError> {
        if bytes.len() > MAX_SERIAL_BYTES {
            return Err(BlockError::InvalidData("serialized document exceeds limit"));
        }
        let mut reader = ByteReader { bytes, pos: 0 };
        let magic = reader.read_exact::<8>()?;
        if magic != SERIAL_MAGIC {
            return Err(BlockError::InvalidData("invalid block document magic"));
        }
        let version = reader.read_u32()?;
        if version != SERIAL_VERSION {
            return Err(BlockError::InvalidData(
                "unsupported block document version",
            ));
        }
        let next_id_counter = reader.read_u64()?;
        let def_count = reader.read_u32()? as usize;
        if def_count > MAX_SERIAL_RECORDS {
            return Err(BlockError::InvalidData("definition count exceeds limit"));
        }
        let mut definitions = BTreeMap::new();
        for _ in 0..def_count {
            let id = reader.read_exact::<16>()?;
            if is_nil(&id) {
                return Err(BlockError::InvalidIdentity("nil definition id in stream"));
            }
            let name = reader.read_str()?;
            let linked = reader.read_bool()?;
            let member_count = reader.read_u32()? as usize;
            if member_count > MAX_SERIAL_RECORDS {
                return Err(BlockError::InvalidData("member count exceeds limit"));
            }
            let mut members = BTreeMap::new();
            for _ in 0..member_count {
                let member_id = reader.read_exact::<16>()?;
                if is_nil(&member_id) {
                    return Err(BlockError::InvalidIdentity("nil member id in stream"));
                }
                let member_name = reader.read_str()?;
                let tag = reader.read_u8()?;
                let content = match tag {
                    1 => MemberContent::Geometry(read_geometry(&mut reader)?),
                    2 => {
                        let definition_id = reader.read_exact::<16>()?;
                        let transform = read_mat4(&mut reader)?;
                        MemberContent::Instance {
                            definition_id,
                            transform,
                        }
                    }
                    _ => return Err(BlockError::InvalidData("unknown member content tag")),
                };
                if members
                    .insert(
                        member_id,
                        BlockMember {
                            id: member_id,
                            name: member_name,
                            content,
                        },
                    )
                    .is_some()
                {
                    return Err(BlockError::DuplicateEntry("duplicate member id in stream"));
                }
            }
            if definitions
                .insert(
                    id,
                    BlockDefinition {
                        id,
                        name,
                        linked,
                        members,
                    },
                )
                .is_some()
            {
                return Err(BlockError::DuplicateEntry(
                    "duplicate definition id in stream",
                ));
            }
        }

        let obj_count = reader.read_u32()? as usize;
        if obj_count > MAX_SERIAL_RECORDS {
            return Err(BlockError::InvalidData("object count exceeds limit"));
        }
        let mut objects = BTreeMap::new();
        for _ in 0..obj_count {
            let id = reader.read_exact::<16>()?;
            if is_nil(&id) {
                return Err(BlockError::InvalidIdentity("nil object id in stream"));
            }
            let name = reader.read_str()?;
            let locked = reader.read_bool()?;
            let dimmed = reader.read_bool()?;
            let tag = reader.read_u8()?;
            let kind = match tag {
                1 => ModelObjectKind::Geometry(read_geometry(&mut reader)?),
                2 => {
                    let definition_id = reader.read_exact::<16>()?;
                    if !definitions.contains_key(&definition_id) {
                        return Err(BlockError::NotFound(
                            "instance references missing definition",
                        ));
                    }
                    let transform = read_mat4(&mut reader)?;
                    ModelObjectKind::Instance {
                        definition_id,
                        transform,
                    }
                }
                _ => return Err(BlockError::InvalidData("unknown object kind tag")),
            };
            if objects
                .insert(
                    id,
                    ModelObject {
                        id,
                        name,
                        locked,
                        dimmed,
                        kind,
                    },
                )
                .is_some()
            {
                return Err(BlockError::DuplicateEntry("duplicate object id in stream"));
            }
        }

        if reader.remaining() != 0 {
            return Err(BlockError::InvalidData("trailing bytes in block document"));
        }

        let doc = Self {
            definitions,
            objects,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            active_edit: None,
            next_id_counter,
        };
        // Verify no cycles exist across the entire definition graph in one iterative pass.
        let mut active = BTreeSet::new();
        let mut completed = BTreeSet::new();
        for &root_id in doc.definitions.keys() {
            if completed.contains(&root_id) {
                continue;
            }
            let mut stack: Vec<(DefinitionId, bool)> = vec![(root_id, false)];
            while let Some((cur, leaving)) = stack.pop() {
                if leaving {
                    active.remove(&cur);
                    completed.insert(cur);
                    continue;
                }
                if completed.contains(&cur) {
                    continue;
                }
                if !active.insert(cur) {
                    return Err(BlockError::CycleDetected);
                }
                stack.push((cur, true));
                let def = doc.definitions.get(&cur).ok_or(BlockError::NotFound(
                    "nested member references missing definition",
                ))?;
                for member in def.members.values() {
                    if let MemberContent::Instance { definition_id, .. } = member.content {
                        if active.contains(&definition_id) {
                            return Err(BlockError::CycleDetected);
                        }
                        if !doc.definitions.contains_key(&definition_id) {
                            return Err(BlockError::NotFound(
                                "nested member references missing definition",
                            ));
                        }
                        if !completed.contains(&definition_id) {
                            stack.push((definition_id, false));
                        }
                    }
                }
            }
        }
        Ok(doc)
    }
}

fn write_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn write_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    write_u32(out, bytes.len() as u32);
    out.extend_from_slice(bytes);
}

fn write_f64(out: &mut Vec<u8>, v: f64) {
    out.extend_from_slice(&canonical_f64(v).to_le_bytes());
}

fn write_pt3(out: &mut Vec<u8>, pt: &[f64; 3]) {
    for &c in pt {
        write_f64(out, c);
    }
}

fn write_mat4(out: &mut Vec<u8>, m: &Mat4) {
    for row in &m.rows {
        for &c in row {
            write_f64(out, c);
        }
    }
}

fn write_geometry(out: &mut Vec<u8>, g: &ExactGeometry) {
    match g {
        ExactGeometry::Box {
            origin,
            x_axis,
            y_axis,
            z_axis,
        } => {
            out.push(1);
            write_pt3(out, origin);
            write_pt3(out, x_axis);
            write_pt3(out, y_axis);
            write_pt3(out, z_axis);
        }
        ExactGeometry::Cylinder {
            base_center,
            x_axis,
            y_axis,
            z_axis,
        } => {
            out.push(2);
            write_pt3(out, base_center);
            write_pt3(out, x_axis);
            write_pt3(out, y_axis);
            write_pt3(out, z_axis);
        }
        ExactGeometry::Curve {
            degree,
            closed,
            control_points,
        } => {
            out.push(3);
            write_u32(out, *degree);
            out.push(u8::from(*closed));
            write_u32(out, control_points.len() as u32);
            for pt in control_points {
                write_pt3(out, pt);
            }
        }
        ExactGeometry::Point(pt) => {
            out.push(4);
            write_pt3(out, pt);
        }
        ExactGeometry::Brep { faces, vertices } => {
            out.push(5);
            write_u32(out, faces.len() as u32);
            for &face in faces {
                out.push(face as u8);
            }
            write_u32(out, vertices.len() as u32);
            for pt in vertices {
                write_pt3(out, pt);
            }
        }
    }
}

struct ByteReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], BlockError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(BlockError::InvalidData("offset overflow"))?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(BlockError::InvalidData("unexpected end of stream"))?;
        self.pos = end;
        Ok(slice)
    }

    fn read_exact<const N: usize>(&mut self) -> Result<[u8; N], BlockError> {
        let slice = self.read_slice(N)?;
        slice
            .try_into()
            .map_err(|_| BlockError::InvalidData("invalid fixed slice"))
    }

    fn read_u8(&mut self) -> Result<u8, BlockError> {
        let [b] = self.read_exact::<1>()?;
        Ok(b)
    }

    fn read_bool(&mut self) -> Result<bool, BlockError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(BlockError::InvalidData("invalid boolean byte")),
        }
    }

    fn read_u32(&mut self) -> Result<u32, BlockError> {
        Ok(u32::from_le_bytes(self.read_exact::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, BlockError> {
        Ok(u64::from_le_bytes(self.read_exact::<8>()?))
    }

    fn read_f64(&mut self) -> Result<f64, BlockError> {
        let val = f64::from_le_bytes(self.read_exact::<8>()?);
        if !val.is_finite() {
            return Err(BlockError::NonFiniteGeometry);
        }
        Ok(val)
    }

    fn read_pt3(&mut self) -> Result<[f64; 3], BlockError> {
        Ok([self.read_f64()?, self.read_f64()?, self.read_f64()?])
    }

    fn read_str(&mut self) -> Result<String, BlockError> {
        let len = self.read_u32()? as usize;
        if len > MAX_TEXT_BYTES {
            return Err(BlockError::InvalidData("string field exceeds limit"));
        }
        let slice = self.read_slice(len)?;
        std::str::from_utf8(slice)
            .map(str::to_owned)
            .map_err(|_| BlockError::InvalidData("invalid UTF-8 string"))
    }
}

fn read_mat4(reader: &mut ByteReader<'_>) -> Result<Mat4, BlockError> {
    let mut rows = [[0.0; 4]; 4];
    for row in &mut rows {
        for cell in row {
            *cell = reader.read_f64()?;
        }
    }
    Mat4::from_rows(rows)
}

fn read_geometry(reader: &mut ByteReader<'_>) -> Result<ExactGeometry, BlockError> {
    let tag = reader.read_u8()?;
    let geom = match tag {
        1 => ExactGeometry::Box {
            origin: reader.read_pt3()?,
            x_axis: reader.read_pt3()?,
            y_axis: reader.read_pt3()?,
            z_axis: reader.read_pt3()?,
        },
        2 => ExactGeometry::Cylinder {
            base_center: reader.read_pt3()?,
            x_axis: reader.read_pt3()?,
            y_axis: reader.read_pt3()?,
            z_axis: reader.read_pt3()?,
        },
        3 => {
            let degree = reader.read_u32()?;
            let closed = reader.read_bool()?;
            let count = reader.read_u32()? as usize;
            if count == 0 || count > MAX_SERIAL_RECORDS {
                return Err(BlockError::InvalidData("invalid curve control point count"));
            }
            let mut control_points = Vec::with_capacity(count);
            for _ in 0..count {
                control_points.push(reader.read_pt3()?);
            }
            ExactGeometry::Curve {
                degree,
                closed,
                control_points,
            }
        }
        4 => ExactGeometry::Point(reader.read_pt3()?),
        5 => {
            let face_count = reader.read_u32()? as usize;
            if face_count > MAX_SERIAL_RECORDS {
                return Err(BlockError::InvalidData("brep face count exceeds limit"));
            }
            let mut faces = Vec::with_capacity(face_count);
            for _ in 0..face_count {
                faces.push(SurfaceKind::from_tag(reader.read_u8()?)?);
            }
            let vert_count = reader.read_u32()? as usize;
            if vert_count > MAX_SERIAL_RECORDS {
                return Err(BlockError::InvalidData("brep vertex count exceeds limit"));
            }
            let mut vertices = Vec::with_capacity(vert_count);
            for _ in 0..vert_count {
                vertices.push(reader.read_pt3()?);
            }
            ExactGeometry::Brep { faces, vertices }
        }
        _ => return Err(BlockError::InvalidData("unknown geometry tag")),
    };
    geom.validate()?;
    Ok(geom)
}
