// SPDX-License-Identifier: GPL-3.0-or-later

//! Pure-Rust block definition and instance table engine (#986).
//!
//! Stores reusable block definitions (`BlockDefinition`) with their member geometry
//! transformed relative to a picked base point (`T(-base_point)`), places block
//! instances (`BlockInstance`) with `T(+base_point)` so reconstructed world geometry
//! matches original exact geometry within `1e-12`, preserves exact analytic B-rep
//! surfaces (`Plane`, `Cylinder`, etc.) without tessellation, prevents direct and
//! transitive nesting cycles, supports single-step Undo restoration with original
//! object IDs, and provides deterministic binary round-trip serialization.

use crate::zlib::crc32;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Magic header for deterministic serialized block-document archives.
pub const BLOCK_STREAM_MAGIC: &[u8; 8] = b"NWBLK001";
/// Binary format version for [`BlockDocument::to_bytes`] / [`BlockDocument::from_bytes`].
pub const BLOCK_STREAM_VERSION: u32 = 1;
/// Maximum UTF-8 bytes allowed in any single text field (name, description, URL).
pub const MAX_TEXT_BYTES: usize = 16_384;
/// Maximum active model objects in one document.
pub const MAX_OBJECTS: usize = 65_536;
/// Maximum block definitions in one document.
pub const MAX_DEFINITIONS: usize = 65_536;
/// Maximum members in one block definition.
pub const MAX_MEMBERS_PER_DEFINITION: usize = 65_536;
/// Maximum faces in one exact B-rep.
pub const MAX_FACES_PER_BREP: usize = 65_536;
/// Maximum control points in one NURBS surface.
pub const MAX_CONTROL_POINTS: usize = 65_536;
/// Exact world-space reconstruction tolerance after `T(+base) * T(-base)`.
pub const WORLD_RECONSTRUCTION_TOLERANCE: f64 = 1e-12;

/// Stable 16-byte object identifier. All-zero is nil and invalid.
pub type ObjectId = [u8; 16];
/// Stable 16-byte block definition identifier. All-zero is nil and invalid.
pub type DefinitionId = [u8; 16];
/// All-zero invalid identifier sentinel.
pub const NIL_ID: [u8; 16] = [0u8; 16];

/// Errors returned by block operations and serialization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockError {
    EmptySelection,
    InvalidIdentity(String),
    ObjectNotFound(ObjectId),
    DuplicateObjectId(ObjectId),
    NonFiniteGeometry(String),
    InvalidGeometry(String),
    NonRigidTransformNotSupported,
    EmptyDefinitionName,
    NameTooLong,
    NameAlreadyExists {
        existing_id: DefinitionId,
        name: String,
    },
    DefinitionNotFound(String),
    CyclicReference {
        definition_id: DefinitionId,
        offending_child_id: DefinitionId,
    },
    UndoConflict(String),
    LimitExceeded(String),
    CorruptStream(String),
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptySelection => f.write_str("block selection must not be empty"),
            Self::InvalidIdentity(msg) => write!(f, "invalid identity: {msg}"),
            Self::ObjectNotFound(id) => write!(f, "object not found: {id:02x?}"),
            Self::DuplicateObjectId(id) => write!(f, "duplicate object id: {id:02x?}"),
            Self::NonFiniteGeometry(msg) => write!(f, "non-finite value: {msg}"),
            Self::InvalidGeometry(msg) => write!(f, "invalid exact geometry: {msg}"),
            Self::NonRigidTransformNotSupported => f.write_str(
                "non-rigid or singular transform is not supported on exact analytic surfaces",
            ),
            Self::EmptyDefinitionName => f.write_str("block definition name must not be empty"),
            Self::NameTooLong => f.write_str("block text field exceeds byte limit"),
            Self::NameAlreadyExists { name, .. } => {
                write!(f, "block definition '{name}' already exists")
            }
            Self::DefinitionNotFound(name) => {
                write!(f, "block definition '{name}' was not found")
            }
            Self::CyclicReference { .. } => {
                f.write_str("redefining this block would create a circular reference")
            }
            Self::UndoConflict(msg) => write!(f, "undo conflict: {msg}"),
            Self::LimitExceeded(msg) => write!(f, "limit exceeded: {msg}"),
            Self::CorruptStream(msg) => write!(f, "corrupt block stream: {msg}"),
        }
    }
}

impl std::error::Error for BlockError {}

fn check_finite_point(p: [f64; 3], label: &str) -> Result<(), BlockError> {
    let [x, y, z] = p;
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return Err(BlockError::NonFiniteGeometry(label.to_owned()));
    }
    Ok(())
}

fn check_text(text: &str, label: &str) -> Result<(), BlockError> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(BlockError::LimitExceeded(format!(
            "{label} exceeds {MAX_TEXT_BYTES} bytes"
        )));
    }
    if text.contains('\0') {
        return Err(BlockError::InvalidGeometry(format!(
            "{label} must not contain NUL bytes"
        )));
    }
    Ok(())
}

fn normalize_name(name: &str) -> Result<String, BlockError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(BlockError::EmptyDefinitionName);
    }
    check_text(trimmed, "block definition name")?;
    Ok(trimmed.to_owned())
}

fn name_key(name: &str) -> String {
    name.trim().to_lowercase()
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let [ax, ay, az] = a;
    let [bx, by, bz] = b;
    ax * bx + ay * by + az * bz
}

fn norm3(v: [f64; 3]) -> f64 {
    dot3(v, v).sqrt()
}

/// Row-major 4x4 homogeneous affine transform matrix.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform4x4 {
    pub rows: [[f64; 4]; 4],
}

impl Transform4x4 {
    /// Identity 4x4 transform.
    pub const IDENTITY: Self = Self {
        rows: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };

    /// Pure translation by `delta = [dx, dy, dz]`.
    pub fn translation(delta: [f64; 3]) -> Result<Self, BlockError> {
        check_finite_point(delta, "translation vector")?;
        let [dx, dy, dz] = delta;
        Ok(Self {
            rows: [
                [1.0, 0.0, 0.0, dx],
                [0.0, 1.0, 0.0, dy],
                [0.0, 0.0, 1.0, dz],
                [0.0, 0.0, 0.0, 1.0],
            ],
        })
    }

    /// True if all 16 matrix entries are finite.
    pub fn is_finite(&self) -> bool {
        self.rows.iter().flatten().all(|v| v.is_finite())
    }

    /// Matrix multiplication `self * rhs`.
    pub fn mul(&self, rhs: &Self) -> Result<Self, BlockError> {
        if !self.is_finite() || !rhs.is_finite() {
            return Err(BlockError::NonFiniteGeometry("transform matrix".into()));
        }
        let [a0, a1, a2, a3] = self.rows;
        let [b0, b1, b2, b3] = rhs.rows;
        let mul_row = |r: [f64; 4]| -> [f64; 4] {
            let [r0, r1, r2, r3] = r;
            let [b00, b01, b02, b03] = b0;
            let [b10, b11, b12, b13] = b1;
            let [b20, b21, b22, b23] = b2;
            let [b30, b31, b32, b33] = b3;
            [
                r0 * b00 + r1 * b10 + r2 * b20 + r3 * b30,
                r0 * b01 + r1 * b11 + r2 * b21 + r3 * b31,
                r0 * b02 + r1 * b12 + r2 * b22 + r3 * b32,
                r0 * b03 + r1 * b13 + r2 * b23 + r3 * b33,
            ]
        };
        let result = Self {
            rows: [mul_row(a0), mul_row(a1), mul_row(a2), mul_row(a3)],
        };
        if !result.is_finite() {
            return Err(BlockError::NonFiniteGeometry(
                "composed transform matrix".into(),
            ));
        }
        Ok(result)
    }

    /// Applies the affine transform to a 3D point.
    pub fn transform_point(&self, point: [f64; 3]) -> Result<[f64; 3], BlockError> {
        if !self.is_finite() {
            return Err(BlockError::NonFiniteGeometry("transform matrix".into()));
        }
        check_finite_point(point, "point")?;
        let [px, py, pz] = point;
        let [[m00, m01, m02, m03], [m10, m11, m12, m13], [m20, m21, m22, m23], _] = self.rows;
        let out = [
            m00 * px + m01 * py + m02 * pz + m03,
            m10 * px + m11 * py + m12 * pz + m13,
            m20 * px + m21 * py + m22 * pz + m23,
        ];
        check_finite_point(out, "transformed point")?;
        Ok(out)
    }

    /// Applies only the linear 3x3 part to a 3D direction vector.
    pub fn transform_vector(&self, vec: [f64; 3]) -> Result<[f64; 3], BlockError> {
        if !self.is_finite() {
            return Err(BlockError::NonFiniteGeometry("transform matrix".into()));
        }
        check_finite_point(vec, "vector")?;
        let [vx, vy, vz] = vec;
        let [[m00, m01, m02, _], [m10, m11, m12, _], [m20, m21, m22, _], _] = self.rows;
        let out = [
            m00 * vx + m01 * vy + m02 * vz,
            m10 * vx + m11 * vy + m12 * vz,
            m20 * vx + m21 * vy + m22 * vz,
        ];
        check_finite_point(out, "transformed vector")?;
        Ok(out)
    }

    /// Extracts the uniform positive scale if the linear 3x3 part is an orthogonal
    /// similarity transform (translation/rotation/uniform scale). Returns `None` on
    /// shear, reflection, singularity, or non-uniform scale.
    fn uniform_positive_scale(&self) -> Option<f64> {
        let [[m00, m01, m02, _], [m10, m11, m12, _], [m20, m21, m22, _], [m30, m31, m32, m33]] =
            self.rows;
        if (m30 != 0.0) || (m31 != 0.0) || (m32 != 0.0) || ((m33 - 1.0).abs() > 1e-12) {
            return None;
        }
        let c0 = [m00, m10, m20];
        let c1 = [m01, m11, m21];
        let c2 = [m02, m12, m22];
        let s0 = norm3(c0);
        let s1 = norm3(c1);
        let s2 = norm3(c2);
        if !s0.is_finite() || s0 <= 1e-12 {
            return None;
        }
        let tol = 1e-9 * s0;
        if (s0 - s1).abs() > tol || (s0 - s2).abs() > tol {
            return None;
        }
        let ortho_tol = 1e-9 * s0 * s0;
        if dot3(c0, c1).abs() > ortho_tol
            || dot3(c1, c2).abs() > ortho_tol
            || dot3(c2, c0).abs() > ortho_tol
        {
            return None;
        }
        let cross01 = [
            c0[1] * c1[2] - c0[2] * c1[1],
            c0[2] * c1[0] - c0[0] * c1[2],
            c0[0] * c1[1] - c0[1] * c1[0],
        ];
        if dot3(cross01, c2) <= 0.0 {
            return None;
        }
        Some(s0)
    }

    /// True when the matrix is finite and is a valid affine similarity transform
    /// (last row `[0, 0, 0, 1]` and invertible positive uniform scale).
    pub fn is_valid_affine(&self) -> bool {
        self.is_finite() && self.uniform_positive_scale().is_some()
    }

    /// True if every entry matches `other` within `tol`.
    pub fn approx_eq(&self, other: &Self, tol: f64) -> bool {
        self.rows
            .iter()
            .flatten()
            .zip(other.rows.iter().flatten())
            .all(|(a, b)| (a - b).abs() <= tol)
    }
}

fn transform_unit_vector(
    xf: &Transform4x4,
    dir: [f64; 3],
    scale: f64,
) -> Result<[f64; 3], BlockError> {
    let raw = xf.transform_vector(dir)?;
    let [rx, ry, rz] = raw;
    let inv = 1.0 / scale;
    let out = [rx * inv, ry * inv, rz * inv];
    check_finite_point(out, "unit direction")?;
    Ok(out)
}

/// Analytic surface classification used to verify exact B-rep preservation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SurfaceKind {
    Plane,
    Cylinder,
    Cone,
    Sphere,
    Torus,
    NurbsSurface,
}

/// Exact mathematical surface underlying a B-rep face.
#[derive(Clone, Debug, PartialEq)]
pub enum ExactSurface {
    Plane {
        origin: [f64; 3],
        x_axis: [f64; 3],
        y_axis: [f64; 3],
        normal: [f64; 3],
        u_domain: [f64; 2],
        v_domain: [f64; 2],
    },
    Cylinder {
        origin: [f64; 3],
        axis: [f64; 3],
        x_axis: [f64; 3],
        radius: f64,
        height: f64,
    },
    Sphere {
        center: [f64; 3],
        radius: f64,
    },
    NurbsSurface {
        degree_u: u8,
        degree_v: u8,
        count_u: u32,
        count_v: u32,
        knots_u: Vec<f64>,
        knots_v: Vec<f64>,
        control_points: Vec<[f64; 4]>,
    },
}

impl ExactSurface {
    /// Returns the exact analytic surface kind.
    pub fn kind(&self) -> SurfaceKind {
        match self {
            Self::Plane { .. } => SurfaceKind::Plane,
            Self::Cylinder { .. } => SurfaceKind::Cylinder,
            Self::Sphere { .. } => SurfaceKind::Sphere,
            Self::NurbsSurface { .. } => SurfaceKind::NurbsSurface,
        }
    }

    /// True if all numeric fields are finite and positive parameters are valid.
    pub fn is_finite(&self) -> bool {
        match self {
            Self::Plane {
                origin,
                x_axis,
                y_axis,
                normal,
                u_domain,
                v_domain,
            } => {
                origin.iter().all(|v| v.is_finite())
                    && x_axis.iter().all(|v| v.is_finite())
                    && y_axis.iter().all(|v| v.is_finite())
                    && normal.iter().all(|v| v.is_finite())
                    && u_domain.iter().all(|v| v.is_finite())
                    && v_domain.iter().all(|v| v.is_finite())
            }
            Self::Cylinder {
                origin,
                axis,
                x_axis,
                radius,
                height,
            } => {
                origin.iter().all(|v| v.is_finite())
                    && axis.iter().all(|v| v.is_finite())
                    && x_axis.iter().all(|v| v.is_finite())
                    && radius.is_finite()
                    && *radius > 0.0
                    && height.is_finite()
                    && *height > 0.0
            }
            Self::Sphere { center, radius } => {
                center.iter().all(|v| v.is_finite()) && radius.is_finite() && *radius > 0.0
            }
            Self::NurbsSurface {
                degree_u,
                degree_v,
                count_u,
                count_v,
                knots_u,
                knots_v,
                control_points,
            } => {
                let expected_cps = (*count_u as usize).checked_mul(*count_v as usize);
                let expected_ku = (*count_u as usize)
                    .checked_add(*degree_u as usize)
                    .and_then(|v| v.checked_add(1));
                let expected_kv = (*count_v as usize)
                    .checked_add(*degree_v as usize)
                    .and_then(|v| v.checked_add(1));
                *degree_u >= 1
                    && *degree_v >= 1
                    && *count_u as usize > *degree_u as usize
                    && *count_v as usize > *degree_v as usize
                    && expected_cps == Some(control_points.len())
                    && expected_ku == Some(knots_u.len())
                    && expected_kv == Some(knots_v.len())
                    && control_points.len() <= MAX_CONTROL_POINTS
                    && knots_u.iter().all(|k| k.is_finite())
                    && knots_v.iter().all(|k| k.is_finite())
                    && knots_u.windows(2).all(|w| matches!(w, [a, b] if a <= b))
                    && knots_v.windows(2).all(|w| matches!(w, [a, b] if a <= b))
                    && control_points
                        .iter()
                        .all(|cp| cp.iter().all(|v| v.is_finite()) && cp[3] > 0.0)
            }
        }
    }

    /// Transforms this exact analytic surface without tessellation or mesh approximation.
    pub fn transformed(&self, xf: &Transform4x4) -> Result<Self, BlockError> {
        let Some(scale) = xf.uniform_positive_scale() else {
            return Err(BlockError::NonRigidTransformNotSupported);
        };
        match self {
            Self::Plane {
                origin,
                x_axis,
                y_axis,
                normal,
                u_domain,
                v_domain,
            } => {
                let [u0, u1] = *u_domain;
                let [v0, v1] = *v_domain;
                Ok(Self::Plane {
                    origin: xf.transform_point(*origin)?,
                    x_axis: transform_unit_vector(xf, *x_axis, scale)?,
                    y_axis: transform_unit_vector(xf, *y_axis, scale)?,
                    normal: transform_unit_vector(xf, *normal, scale)?,
                    u_domain: [u0 * scale, u1 * scale],
                    v_domain: [v0 * scale, v1 * scale],
                })
            }
            Self::Cylinder {
                origin,
                axis,
                x_axis,
                radius,
                height,
            } => {
                let new_radius = *radius * scale;
                let new_height = *height * scale;
                if !new_radius.is_finite()
                    || new_radius <= 0.0
                    || !new_height.is_finite()
                    || new_height <= 0.0
                {
                    return Err(BlockError::NonFiniteGeometry("cylinder dimensions".into()));
                }
                Ok(Self::Cylinder {
                    origin: xf.transform_point(*origin)?,
                    axis: transform_unit_vector(xf, *axis, scale)?,
                    x_axis: transform_unit_vector(xf, *x_axis, scale)?,
                    radius: new_radius,
                    height: new_height,
                })
            }
            Self::Sphere { center, radius } => {
                let new_radius = *radius * scale;
                if !new_radius.is_finite() || new_radius <= 0.0 {
                    return Err(BlockError::NonFiniteGeometry("sphere radius".into()));
                }
                Ok(Self::Sphere {
                    center: xf.transform_point(*center)?,
                    radius: new_radius,
                })
            }
            Self::NurbsSurface {
                degree_u,
                degree_v,
                count_u,
                count_v,
                knots_u,
                knots_v,
                control_points,
            } => {
                let mut next = Vec::with_capacity(control_points.len());
                for &[wx, wy, wz, w] in control_points {
                    if !w.is_finite() || w <= 0.0 {
                        return Err(BlockError::InvalidGeometry(
                            "NURBS control point weight must be positive and finite".into(),
                        ));
                    }
                    let [px, py, pz] = xf.transform_point([wx / w, wy / w, wz / w])?;
                    let rx = px * w;
                    let ry = py * w;
                    let rz = pz * w;
                    if !rx.is_finite() || !ry.is_finite() || !rz.is_finite() {
                        return Err(BlockError::NonFiniteGeometry(
                            "reweighted NURBS control point overflows".into(),
                        ));
                    }
                    next.push([rx, ry, rz, w]);
                }
                Ok(Self::NurbsSurface {
                    degree_u: *degree_u,
                    degree_v: *degree_v,
                    count_u: *count_u,
                    count_v: *count_v,
                    knots_u: knots_u.clone(),
                    knots_v: knots_v.clone(),
                    control_points: next,
                })
            }
        }
    }

    /// Reference point representing the surface placement in 3D space.
    pub fn anchor_point(&self) -> [f64; 3] {
        match self {
            Self::Plane { origin, .. } | Self::Cylinder { origin, .. } => *origin,
            Self::Sphere { center, .. } => *center,
            Self::NurbsSurface { control_points, .. } => control_points
                .first()
                .map(|&[wx, wy, wz, w]| {
                    if w != 0.0 {
                        [wx / w, wy / w, wz / w]
                    } else {
                        [0.0; 3]
                    }
                })
                .unwrap_or([0.0; 3]),
        }
    }
}

/// Exact outer trim boundary of an [`ExactFace`] in surface parameter space.
#[derive(Clone, Debug, PartialEq)]
pub enum ExactFaceBoundary {
    PlanarRect {
        u_domain: [f64; 2],
        v_domain: [f64; 2],
    },
    PlanarCircle {
        center_uv: [f64; 2],
        radius: f64,
    },
    CylinderBand {
        radius: f64,
        height: f64,
    },
    FullSphere {
        radius: f64,
    },
    NurbsPatch,
}

impl ExactFaceBoundary {
    pub fn is_finite(&self) -> bool {
        match self {
            Self::PlanarRect { u_domain, v_domain } => {
                u_domain.iter().all(|v| v.is_finite())
                    && v_domain.iter().all(|v| v.is_finite())
                    && u_domain[1] > u_domain[0]
                    && v_domain[1] > v_domain[0]
            }
            Self::PlanarCircle { center_uv, radius } => {
                center_uv.iter().all(|v| v.is_finite()) && radius.is_finite() && *radius > 0.0
            }
            Self::CylinderBand { radius, height } => {
                radius.is_finite() && *radius > 0.0 && height.is_finite() && *height > 0.0
            }
            Self::FullSphere { radius } => radius.is_finite() && *radius > 0.0,
            Self::NurbsPatch => true,
        }
    }

    pub fn transformed(&self, xf: &Transform4x4) -> Result<Self, BlockError> {
        let Some(scale) = xf.uniform_positive_scale() else {
            return Err(BlockError::NonRigidTransformNotSupported);
        };
        match self {
            Self::PlanarRect { u_domain, v_domain } => Ok(Self::PlanarRect {
                u_domain: [u_domain[0] * scale, u_domain[1] * scale],
                v_domain: [v_domain[0] * scale, v_domain[1] * scale],
            }),
            Self::PlanarCircle { center_uv, radius } => {
                let r = *radius * scale;
                if !r.is_finite() || r <= 0.0 {
                    return Err(BlockError::NonFiniteGeometry("circle trim radius".into()));
                }
                Ok(Self::PlanarCircle {
                    center_uv: [center_uv[0] * scale, center_uv[1] * scale],
                    radius: r,
                })
            }
            Self::CylinderBand { radius, height } => {
                let r = *radius * scale;
                let h = *height * scale;
                if !r.is_finite() || r <= 0.0 || !h.is_finite() || h <= 0.0 {
                    return Err(BlockError::NonFiniteGeometry("cylinder trim band".into()));
                }
                Ok(Self::CylinderBand {
                    radius: r,
                    height: h,
                })
            }
            Self::FullSphere { radius } => {
                let r = *radius * scale;
                if !r.is_finite() || r <= 0.0 {
                    return Err(BlockError::NonFiniteGeometry("sphere trim radius".into()));
                }
                Ok(Self::FullSphere { radius: r })
            }
            Self::NurbsPatch => Ok(Self::NurbsPatch),
        }
    }
}

/// One exact face inside an [`ExactBrep`], pairing its supporting surface with its exact trim boundary.
#[derive(Clone, Debug, PartialEq)]
pub struct ExactFace {
    pub surface: ExactSurface,
    pub boundary: ExactFaceBoundary,
}

impl ExactFace {
    pub fn kind(&self) -> SurfaceKind {
        self.surface.kind()
    }

    pub fn is_finite(&self) -> bool {
        self.surface.is_finite() && self.boundary.is_finite()
    }

    pub fn transformed(&self, xf: &Transform4x4) -> Result<Self, BlockError> {
        Ok(Self {
            surface: self.surface.transformed(xf)?,
            boundary: self.boundary.transformed(xf)?,
        })
    }
}

/// Exact B-rep solid or polysurface backed by analytic or NURBS faces (never a mesh).
#[derive(Clone, Debug, PartialEq)]
pub struct ExactBrep {
    pub faces: Vec<ExactFace>,
}

impl ExactBrep {
    /// Builds an exact axis-aligned 6-face planar box (`{Plane: 6}`).
    pub fn analytic_box(min_corner: [f64; 3], max_corner: [f64; 3]) -> Result<Self, BlockError> {
        check_finite_point(min_corner, "box min corner")?;
        check_finite_point(max_corner, "box max corner")?;
        let [x0, y0, z0] = min_corner;
        let [x1, y1, z1] = max_corner;
        let dx = x1 - x0;
        let dy = y1 - y0;
        let dz = z1 - z0;
        if !dx.is_finite()
            || !dy.is_finite()
            || !dz.is_finite()
            || dx <= 0.0
            || dy <= 0.0
            || dz <= 0.0
        {
            return Err(BlockError::InvalidGeometry(
                "box extents must be strictly positive".into(),
            ));
        }
        let faces = vec![
            ExactFace {
                surface: ExactSurface::Plane {
                    origin: [x0, y0, z0],
                    x_axis: [1.0, 0.0, 0.0],
                    y_axis: [0.0, 1.0, 0.0],
                    normal: [0.0, 0.0, -1.0],
                    u_domain: [0.0, dx],
                    v_domain: [0.0, dy],
                },
                boundary: ExactFaceBoundary::PlanarRect {
                    u_domain: [0.0, dx],
                    v_domain: [0.0, dy],
                },
            },
            ExactFace {
                surface: ExactSurface::Plane {
                    origin: [x0, y0, z1],
                    x_axis: [1.0, 0.0, 0.0],
                    y_axis: [0.0, 1.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    u_domain: [0.0, dx],
                    v_domain: [0.0, dy],
                },
                boundary: ExactFaceBoundary::PlanarRect {
                    u_domain: [0.0, dx],
                    v_domain: [0.0, dy],
                },
            },
            ExactFace {
                surface: ExactSurface::Plane {
                    origin: [x0, y0, z0],
                    x_axis: [1.0, 0.0, 0.0],
                    y_axis: [0.0, 0.0, 1.0],
                    normal: [0.0, -1.0, 0.0],
                    u_domain: [0.0, dx],
                    v_domain: [0.0, dz],
                },
                boundary: ExactFaceBoundary::PlanarRect {
                    u_domain: [0.0, dx],
                    v_domain: [0.0, dz],
                },
            },
            ExactFace {
                surface: ExactSurface::Plane {
                    origin: [x0, y1, z0],
                    x_axis: [1.0, 0.0, 0.0],
                    y_axis: [0.0, 0.0, 1.0],
                    normal: [0.0, 1.0, 0.0],
                    u_domain: [0.0, dx],
                    v_domain: [0.0, dz],
                },
                boundary: ExactFaceBoundary::PlanarRect {
                    u_domain: [0.0, dx],
                    v_domain: [0.0, dz],
                },
            },
            ExactFace {
                surface: ExactSurface::Plane {
                    origin: [x0, y0, z0],
                    x_axis: [0.0, 1.0, 0.0],
                    y_axis: [0.0, 0.0, 1.0],
                    normal: [-1.0, 0.0, 0.0],
                    u_domain: [0.0, dy],
                    v_domain: [0.0, dz],
                },
                boundary: ExactFaceBoundary::PlanarRect {
                    u_domain: [0.0, dy],
                    v_domain: [0.0, dz],
                },
            },
            ExactFace {
                surface: ExactSurface::Plane {
                    origin: [x1, y0, z0],
                    x_axis: [0.0, 1.0, 0.0],
                    y_axis: [0.0, 0.0, 1.0],
                    normal: [1.0, 0.0, 0.0],
                    u_domain: [0.0, dy],
                    v_domain: [0.0, dz],
                },
                boundary: ExactFaceBoundary::PlanarRect {
                    u_domain: [0.0, dy],
                    v_domain: [0.0, dz],
                },
            },
        ];
        Ok(Self { faces })
    }

    /// Builds an exact vertical cylinder (`{Plane: 2, Cylinder: 1}`) with circular cap trims.
    pub fn analytic_cylinder(
        base_center: [f64; 3],
        radius: f64,
        height: f64,
    ) -> Result<Self, BlockError> {
        check_finite_point(base_center, "cylinder base center")?;
        if !radius.is_finite() || radius <= 0.0 || !height.is_finite() || height <= 0.0 {
            return Err(BlockError::InvalidGeometry(
                "cylinder radius and height must be finite and positive".into(),
            ));
        }
        let [cx, cy, cz] = base_center;
        let top_z = cz + height;
        if !top_z.is_finite() {
            return Err(BlockError::NonFiniteGeometry("cylinder top z".into()));
        }
        let faces = vec![
            ExactFace {
                surface: ExactSurface::Plane {
                    origin: [cx, cy, cz],
                    x_axis: [1.0, 0.0, 0.0],
                    y_axis: [0.0, 1.0, 0.0],
                    normal: [0.0, 0.0, -1.0],
                    u_domain: [-radius, radius],
                    v_domain: [-radius, radius],
                },
                boundary: ExactFaceBoundary::PlanarCircle {
                    center_uv: [0.0, 0.0],
                    radius,
                },
            },
            ExactFace {
                surface: ExactSurface::Plane {
                    origin: [cx, cy, top_z],
                    x_axis: [1.0, 0.0, 0.0],
                    y_axis: [0.0, 1.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    u_domain: [-radius, radius],
                    v_domain: [-radius, radius],
                },
                boundary: ExactFaceBoundary::PlanarCircle {
                    center_uv: [0.0, 0.0],
                    radius,
                },
            },
            ExactFace {
                surface: ExactSurface::Cylinder {
                    origin: [cx, cy, cz],
                    axis: [0.0, 0.0, 1.0],
                    x_axis: [1.0, 0.0, 0.0],
                    radius,
                    height,
                },
                boundary: ExactFaceBoundary::CylinderBand { radius, height },
            },
        ];
        Ok(Self { faces })
    }

    /// Deterministic count of faces grouped by [`SurfaceKind`].
    pub fn face_kind_counts(&self) -> BTreeMap<SurfaceKind, usize> {
        let mut counts = BTreeMap::new();
        for face in &self.faces {
            *counts.entry(face.kind()).or_insert(0) += 1;
        }
        counts
    }

    pub fn face_count(&self) -> usize {
        self.faces.len()
    }

    pub fn is_finite(&self) -> bool {
        !self.faces.is_empty()
            && self.faces.len() <= MAX_FACES_PER_BREP
            && self.faces.iter().all(|f| f.is_finite())
    }

    pub fn transformed(&self, xf: &Transform4x4) -> Result<Self, BlockError> {
        if self.faces.len() > MAX_FACES_PER_BREP {
            return Err(BlockError::LimitExceeded(
                "B-rep face count exceeds limit".into(),
            ));
        }
        let mut out = Vec::with_capacity(self.faces.len());
        for face in &self.faces {
            out.push(face.transformed(xf)?);
        }
        Ok(Self { faces: out })
    }
}

/// Placement of a reusable [`BlockDefinition`] in model space or inside another block.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockInstance {
    pub definition_id: DefinitionId,
    pub transform: Transform4x4,
}

/// Exact geometry payload stored by document objects and block members.
#[derive(Clone, Debug, PartialEq)]
pub enum ExactGeometry {
    Point([f64; 3]),
    Line { start: [f64; 3], end: [f64; 3] },
    Brep(ExactBrep),
    InstanceRef(BlockInstance),
}

impl ExactGeometry {
    pub fn is_finite(&self) -> bool {
        match self {
            Self::Point(p) => check_finite_point(*p, "point").is_ok(),
            Self::Line { start, end } => {
                check_finite_point(*start, "line start").is_ok()
                    && check_finite_point(*end, "line end").is_ok()
            }
            Self::Brep(brep) => brep.is_finite(),
            Self::InstanceRef(inst) => {
                inst.definition_id != NIL_ID && inst.transform.is_valid_affine()
            }
        }
    }

    pub fn transformed(&self, xf: &Transform4x4) -> Result<Self, BlockError> {
        match self {
            Self::Point(p) => Ok(Self::Point(xf.transform_point(*p)?)),
            Self::Line { start, end } => Ok(Self::Line {
                start: xf.transform_point(*start)?,
                end: xf.transform_point(*end)?,
            }),
            Self::Brep(brep) => Ok(Self::Brep(brep.transformed(xf)?)),
            Self::InstanceRef(inst) => Ok(Self::InstanceRef(BlockInstance {
                definition_id: inst.definition_id,
                transform: xf.mul(&inst.transform)?,
            })),
        }
    }

    /// Reference points for comparing world-space reconstruction within tolerance.
    pub fn anchor_points(&self) -> Vec<[f64; 3]> {
        match self {
            Self::Point(p) => vec![*p],
            Self::Line { start, end } => vec![*start, *end],
            Self::Brep(brep) => {
                let mut pts = Vec::new();
                for f in &brep.faces {
                    pts.push(f.surface.anchor_point());
                    if let ExactSurface::NurbsSurface { control_points, .. } = &f.surface {
                        for &[wx, wy, wz, w] in control_points {
                            if w != 0.0 {
                                pts.push([wx / w, wy / w, wz / w]);
                            }
                        }
                    }
                }
                pts
            }
            Self::InstanceRef(inst) => {
                let [[_, _, _, tx], [_, _, _, ty], [_, _, _, tz], _] = inst.transform.rows;
                vec![[tx, ty, tz]]
            }
        }
    }
}

/// Optional metadata carried by a [`BlockDefinition`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockMetadata {
    pub description: String,
    pub url: String,
    pub url_description: String,
}

impl BlockMetadata {
    fn validate(&self) -> Result<(), BlockError> {
        check_text(&self.description, "description")?;
        check_text(&self.url, "url")?;
        check_text(&self.url_description, "url_description")?;
        Ok(())
    }
}

/// An active object in [`BlockDocument`].
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentObject {
    pub id: ObjectId,
    pub name: Option<String>,
    pub layer_index: u32,
    pub geometry: ExactGeometry,
}

impl DocumentObject {
    fn validate(&self) -> Result<(), BlockError> {
        if self.id == NIL_ID {
            return Err(BlockError::InvalidIdentity("object id is nil".into()));
        }
        if let Some(name) = &self.name {
            check_text(name, "object name")?;
        }
        if !self.geometry.is_finite() {
            return Err(BlockError::NonFiniteGeometry("object geometry".into()));
        }
        Ok(())
    }
}

/// A member object stored inside a [`BlockDefinition`] in local definition coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockMember {
    pub original_id: ObjectId,
    pub name: Option<String>,
    pub layer_index: u32,
    pub geometry: ExactGeometry,
}

/// Reusable block definition owned by [`BlockDocument`].
#[derive(Clone, Debug, PartialEq)]
pub struct BlockDefinition {
    pub id: DefinitionId,
    pub name: String,
    pub metadata: BlockMetadata,
    pub members: Vec<BlockMember>,
}

/// Single-step Undo payload produced by [`BlockDocument::create_block`] and
/// [`BlockDocument::redefine_block`].
#[derive(Clone, Debug, PartialEq)]
pub struct UndoBlockRecord {
    pub definition_id: DefinitionId,
    pub previous_definition: Option<BlockDefinition>,
    pub expected_definition: BlockDefinition,
    pub created_instance_id: ObjectId,
    pub removed_objects: Vec<DocumentObject>,
}

/// Parameters for [`BlockDocument::create_block`].
#[derive(Clone, Debug, PartialEq)]
pub struct CreateBlockRequest {
    pub selected_ids: Vec<ObjectId>,
    pub base_point: [f64; 3],
    pub name: String,
    pub metadata: BlockMetadata,
}

/// Parameters for [`BlockDocument::redefine_block`].
#[derive(Clone, Debug, PartialEq)]
pub struct RedefineBlockRequest {
    pub target_definition_id: Option<DefinitionId>,
    pub name: String,
    pub selected_ids: Vec<ObjectId>,
    pub base_point: [f64; 3],
    pub metadata: BlockMetadata,
}

/// Outcome returned by [`BlockDocument::create_block`] and [`BlockDocument::redefine_block`].
#[derive(Clone, Debug, PartialEq)]
pub struct BlockOutcome {
    pub definition_id: DefinitionId,
    pub instance_id: ObjectId,
    pub undo: UndoBlockRecord,
}

/// Pure-Rust document model holding active objects and the block definition table.
///
/// Uses `BTreeMap` / `BTreeSet` exclusively so iteration order and binary serialization
/// are 100% deterministic.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockDocument {
    objects: BTreeMap<ObjectId, DocumentObject>,
    definitions: BTreeMap<DefinitionId, BlockDefinition>,
    name_index: BTreeMap<String, DefinitionId>,
    next_id_counter: u64,
}

impl Default for BlockDocument {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockDocument {
    /// Creates an empty block document.
    pub fn new() -> Self {
        Self {
            objects: BTreeMap::new(),
            definitions: BTreeMap::new(),
            name_index: BTreeMap::new(),
            next_id_counter: 1,
        }
    }

    fn allocate_id_from(&self, counter: &mut u64, tag: u8) -> Result<[u8; 16], BlockError> {
        loop {
            let seq = *counter;
            *counter = seq
                .checked_add(1)
                .ok_or_else(|| BlockError::LimitExceeded("id counter exhausted".into()))?;
            let bytes = seq.to_be_bytes();
            let id = [
                b'N', b'W', b'B', b'L', b'K', tag, 0x01, 0x00, bytes[0], bytes[1], bytes[2],
                bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            ];
            if !self.objects.contains_key(&id) && !self.definitions.contains_key(&id) {
                return Ok(id);
            }
        }
    }

    /// Adds an active object to the document.
    pub fn add_object(&mut self, obj: DocumentObject) -> Result<(), BlockError> {
        obj.validate()?;
        if self.objects.len() >= MAX_OBJECTS {
            return Err(BlockError::LimitExceeded(
                "document object limit reached".into(),
            ));
        }
        if self.objects.contains_key(&obj.id) {
            return Err(BlockError::DuplicateObjectId(obj.id));
        }
        if let ExactGeometry::InstanceRef(inst) = &obj.geometry {
            if !self.definitions.contains_key(&inst.definition_id) {
                return Err(BlockError::InvalidIdentity(
                    "instance references unknown block definition".into(),
                ));
            }
        }
        self.objects.insert(obj.id, obj);
        Ok(())
    }

    pub fn object(&self, id: &ObjectId) -> Option<&DocumentObject> {
        self.objects.get(id)
    }

    pub fn objects(&self) -> &BTreeMap<ObjectId, DocumentObject> {
        &self.objects
    }

    pub fn definitions(&self) -> &BTreeMap<DefinitionId, BlockDefinition> {
        &self.definitions
    }

    pub fn definition(&self, id: &DefinitionId) -> Option<&BlockDefinition> {
        self.definitions.get(id)
    }

    pub fn definition_by_name(&self, name: &str) -> Option<&BlockDefinition> {
        let key = name_key(name);
        let id = self.name_index.get(&key)?;
        self.definitions.get(id)
    }

    /// Generates the next free default block definition name (`Block 01`, `Block 02`, ...).
    pub fn next_free_name(&self) -> String {
        let mut n = 1usize;
        loop {
            let candidate = format!("Block {n:02}");
            if !self.name_index.contains_key(&name_key(&candidate)) {
                return candidate;
            }
            n = n.saturating_add(1);
        }
    }

    /// Counts active model instances referencing `definition_id`.
    pub fn model_instance_count(&self, definition_id: &DefinitionId) -> usize {
        self.objects
            .values()
            .filter(|obj| matches!(&obj.geometry, ExactGeometry::InstanceRef(inst) if &inst.definition_id == definition_id))
            .count()
    }

    /// Counts total references to `definition_id` across active model objects and
    /// nested block definition members.
    pub fn use_count(&self, definition_id: &DefinitionId) -> usize {
        let model_uses = self.model_instance_count(definition_id);
        let nested_uses: usize = self
            .definitions
            .values()
            .map(|def| {
                def.members
                    .iter()
                    .filter(|m| matches!(&m.geometry, ExactGeometry::InstanceRef(inst) if &inst.definition_id == definition_id))
                    .count()
            })
            .sum();
        model_uses + nested_uses
    }

    /// Checks whether including `selected_ids` inside `target_definition_id` would
    /// create a direct (`D -> D`) or transitive (`D -> C -> D`) nesting cycle.
    pub fn would_create_cycle(
        &self,
        target_definition_id: &DefinitionId,
        selected_ids: &[ObjectId],
    ) -> Result<Option<DefinitionId>, BlockError> {
        let mut visited = BTreeSet::new();
        let mut stack = Vec::new();
        for id in selected_ids {
            if *id == NIL_ID {
                return Err(BlockError::InvalidIdentity(
                    "selected object id is nil".into(),
                ));
            }
            let obj = self
                .objects
                .get(id)
                .ok_or(BlockError::ObjectNotFound(*id))?;
            if let ExactGeometry::InstanceRef(inst) = &obj.geometry {
                if inst.definition_id == *target_definition_id {
                    return Ok(Some(inst.definition_id));
                }
                if visited.insert(inst.definition_id) {
                    stack.push((inst.definition_id, inst.definition_id));
                }
            }
        }
        while let Some((top_child, current)) = stack.pop() {
            if current == *target_definition_id {
                return Ok(Some(top_child));
            }
            if let Some(def) = self.definitions.get(&current) {
                for member in &def.members {
                    if let ExactGeometry::InstanceRef(inst) = &member.geometry {
                        if inst.definition_id == *target_definition_id {
                            return Ok(Some(top_child));
                        }
                        if visited.insert(inst.definition_id) {
                            stack.push((top_child, inst.definition_id));
                        }
                    }
                }
            }
        }
        Ok(None)
    }

    fn collect_dedup_selected(
        &self,
        selected_ids: &[ObjectId],
    ) -> Result<Vec<ObjectId>, BlockError> {
        if selected_ids.is_empty() {
            return Err(BlockError::EmptySelection);
        }
        let mut seen = BTreeSet::new();
        let mut ordered = Vec::with_capacity(selected_ids.len());
        for &id in selected_ids {
            if id == NIL_ID {
                return Err(BlockError::InvalidIdentity(
                    "selected object id is nil".into(),
                ));
            }
            if !self.objects.contains_key(&id) {
                return Err(BlockError::ObjectNotFound(id));
            }
            if seen.insert(id) {
                ordered.push(id);
            }
        }
        if ordered.len() > MAX_MEMBERS_PER_DEFINITION {
            return Err(BlockError::LimitExceeded(
                "selected member count exceeds limit".into(),
            ));
        }
        Ok(ordered)
    }

    fn build_members(
        &self,
        ordered_ids: &[ObjectId],
        base_point: [f64; 3],
    ) -> Result<(Vec<BlockMember>, Vec<DocumentObject>, Transform4x4), BlockError> {
        check_finite_point(base_point, "base point")?;
        let [bx, by, bz] = base_point;
        let to_local = Transform4x4::translation([-bx, -by, -bz])?;
        let to_world = Transform4x4::translation([bx, by, bz])?;
        let mut members = Vec::with_capacity(ordered_ids.len());
        let mut originals = Vec::with_capacity(ordered_ids.len());
        for id in ordered_ids {
            let obj = self
                .objects
                .get(id)
                .ok_or(BlockError::ObjectNotFound(*id))?;
            let local_geom = obj.geometry.transformed(&to_local)?;
            let reconstructed = local_geom.transformed(&to_world)?;
            let orig_pts = obj.geometry.anchor_points();
            let recon_pts = reconstructed.anchor_points();
            if orig_pts.len() != recon_pts.len() {
                return Err(BlockError::InvalidGeometry(
                    "world reconstruction anchor count mismatch".into(),
                ));
            }
            for (op, rp) in orig_pts.into_iter().zip(recon_pts) {
                let [ox, oy, oz] = op;
                let [rx, ry, rz] = rp;
                if (ox - rx).abs() > WORLD_RECONSTRUCTION_TOLERANCE
                    || (oy - ry).abs() > WORLD_RECONSTRUCTION_TOLERANCE
                    || (oz - rz).abs() > WORLD_RECONSTRUCTION_TOLERANCE
                {
                    return Err(BlockError::InvalidGeometry(
                        "block world reconstruction exceeds 1e-12 tolerance".into(),
                    ));
                }
            }
            members.push(BlockMember {
                original_id: obj.id,
                name: obj.name.clone(),
                layer_index: obj.layer_index,
                geometry: local_geom,
            });
            originals.push(obj.clone());
        }
        Ok((members, originals, to_world))
    }

    /// Creates a new block definition from `selected_ids`, removes the selected objects
    /// from model space, and replaces them with one block instance at `T(+base_point)`.
    pub fn create_block(&mut self, req: CreateBlockRequest) -> Result<BlockOutcome, BlockError> {
        let name = normalize_name(&req.name)?;
        req.metadata.validate()?;
        if self.definitions.len() >= MAX_DEFINITIONS {
            return Err(BlockError::LimitExceeded(
                "block definition table limit reached".into(),
            ));
        }
        let key = name_key(&name);
        if let Some(&existing_id) = self.name_index.get(&key) {
            return Err(BlockError::NameAlreadyExists { existing_id, name });
        }
        let ordered_ids = self.collect_dedup_selected(&req.selected_ids)?;
        let (members, removed_objects, instance_transform) =
            self.build_members(&ordered_ids, req.base_point)?;

        let mut counter = self.next_id_counter;
        let definition_id = self.allocate_id_from(&mut counter, b'D')?;
        let instance_id = self.allocate_id_from(&mut counter, b'I')?;
        self.next_id_counter = counter;

        for id in &ordered_ids {
            self.objects.remove(id);
        }
        let definition = BlockDefinition {
            id: definition_id,
            name: name.clone(),
            metadata: req.metadata,
            members,
        };
        self.name_index.insert(key, definition_id);
        self.definitions.insert(definition_id, definition.clone());
        self.objects.insert(
            instance_id,
            DocumentObject {
                id: instance_id,
                name: Some(name),
                layer_index: 0,
                geometry: ExactGeometry::InstanceRef(BlockInstance {
                    definition_id,
                    transform: instance_transform,
                }),
            },
        );
        Ok(BlockOutcome {
            definition_id,
            instance_id,
            undo: UndoBlockRecord {
                definition_id,
                previous_definition: None,
                expected_definition: definition,
                created_instance_id: instance_id,
                removed_objects,
            },
        })
    }

    /// Explicitly redefines an existing block definition (matched case-insensitively by
    /// `req.name`), checking for direct or transitive self-nesting cycles before mutating.
    pub fn redefine_block(
        &mut self,
        req: RedefineBlockRequest,
    ) -> Result<BlockOutcome, BlockError> {
        let name = normalize_name(&req.name)?;
        req.metadata.validate()?;
        let key = name_key(&name);
        let definition_id = *self
            .name_index
            .get(&key)
            .ok_or_else(|| BlockError::DefinitionNotFound(name.clone()))?;
        if let Some(expected_id) = req.target_definition_id {
            if expected_id != definition_id {
                return Err(BlockError::InvalidIdentity(
                    "target definition id does not match current definition for name".into(),
                ));
            }
        }
        let previous_definition = self
            .definitions
            .get(&definition_id)
            .cloned()
            .ok_or_else(|| BlockError::DefinitionNotFound(name.clone()))?;
        let ordered_ids = self.collect_dedup_selected(&req.selected_ids)?;
        if let Some(offending_child_id) = self.would_create_cycle(&definition_id, &ordered_ids)? {
            return Err(BlockError::CyclicReference {
                definition_id,
                offending_child_id,
            });
        }
        let (members, removed_objects, instance_transform) =
            self.build_members(&ordered_ids, req.base_point)?;
        let mut counter = self.next_id_counter;
        let instance_id = self.allocate_id_from(&mut counter, b'I')?;
        self.next_id_counter = counter;

        for id in &ordered_ids {
            self.objects.remove(id);
        }
        let updated = BlockDefinition {
            id: definition_id,
            name: name.clone(),
            metadata: req.metadata,
            members,
        };
        self.definitions.insert(definition_id, updated.clone());
        self.objects.insert(
            instance_id,
            DocumentObject {
                id: instance_id,
                name: Some(name),
                layer_index: 0,
                geometry: ExactGeometry::InstanceRef(BlockInstance {
                    definition_id,
                    transform: instance_transform,
                }),
            },
        );
        Ok(BlockOutcome {
            definition_id,
            instance_id,
            undo: UndoBlockRecord {
                definition_id,
                previous_definition: Some(previous_definition),
                expected_definition: updated,
                created_instance_id: instance_id,
                removed_objects,
            },
        })
    }

    /// Reverts a single [`create_block`] or [`redefine_block`] operation, restoring all
    /// original objects with their original IDs and restoring/removing the definition.
    pub fn undo_block(&mut self, undo: &UndoBlockRecord) -> Result<(), BlockError> {
        let Some(created_obj) = self.objects.get(&undo.created_instance_id) else {
            return Err(BlockError::UndoConflict(
                "created block instance is not present in document".into(),
            ));
        };
        if !matches!(
            &created_obj.geometry,
            ExactGeometry::InstanceRef(inst) if inst.definition_id == undo.definition_id
        ) {
            return Err(BlockError::UndoConflict(
                "created object is not an instance of the target definition".into(),
            ));
        }
        let projected_count = self
            .objects
            .len()
            .saturating_sub(1)
            .checked_add(undo.removed_objects.len())
            .ok_or_else(|| BlockError::LimitExceeded("document object count overflows".into()))?;
        if projected_count > MAX_OBJECTS {
            return Err(BlockError::LimitExceeded(
                "undo would exceed document object limit".into(),
            ));
        }
        for orig in &undo.removed_objects {
            if orig.id != undo.created_instance_id && self.objects.contains_key(&orig.id) {
                return Err(BlockError::UndoConflict(
                    "restored object id collides with an active object".into(),
                ));
            }
        }
        let Some(current_def) = self.definitions.get(&undo.definition_id) else {
            return Err(BlockError::UndoConflict(
                "target block definition is not present in document".into(),
            ));
        };
        if current_def != &undo.expected_definition {
            return Err(BlockError::UndoConflict(
                "block definition was modified after this operation (stale undo)".into(),
            ));
        }
        match &undo.previous_definition {
            None => {
                let remaining_model_refs = self
                    .objects
                    .iter()
                    .filter(|(id, obj)| {
                        *id != &undo.created_instance_id
                            && matches!(&obj.geometry, ExactGeometry::InstanceRef(inst) if inst.definition_id == undo.definition_id)
                    })
                    .count();
                let remaining_nested_refs = self
                    .definitions
                    .iter()
                    .filter(|(id, _)| *id != &undo.definition_id)
                    .flat_map(|(_, def)| def.members.iter())
                    .filter(|m| {
                        matches!(&m.geometry, ExactGeometry::InstanceRef(inst) if inst.definition_id == undo.definition_id)
                    })
                    .count();
                if remaining_model_refs > 0 || remaining_nested_refs > 0 {
                    return Err(BlockError::UndoConflict(
                        "cannot undo block creation while other references to it exist".into(),
                    ));
                }
            }
            Some(prev) => {
                if prev.id != undo.definition_id {
                    return Err(BlockError::UndoConflict(
                        "previous definition id mismatch".into(),
                    ));
                }
                let prev_key = name_key(&prev.name);
                if let Some(&owner) = self.name_index.get(&prev_key) {
                    if owner != undo.definition_id {
                        return Err(BlockError::UndoConflict(
                            "restored definition name collides with another definition".into(),
                        ));
                    }
                }
                let mut candidate_defs = self.definitions.clone();
                candidate_defs.insert(prev.id, prev.clone());
                if validate_definition_graph(&candidate_defs).is_err() {
                    return Err(BlockError::UndoConflict(
                        "restoring previous definition would break graph invariants or introduce a cycle".into(),
                    ));
                }
            }
        }

        self.objects.remove(&undo.created_instance_id);
        for orig in &undo.removed_objects {
            self.objects.insert(orig.id, orig.clone());
        }
        match &undo.previous_definition {
            None => {
                if let Some(removed_def) = self.definitions.remove(&undo.definition_id) {
                    self.name_index.remove(&name_key(&removed_def.name));
                }
            }
            Some(prev) => {
                if let Some(cur) = self.definitions.get(&undo.definition_id) {
                    self.name_index.remove(&name_key(&cur.name));
                }
                self.name_index.insert(name_key(&prev.name), prev.id);
                self.definitions.insert(prev.id, prev.clone());
            }
        }
        Ok(())
    }

    /// Reconstructs the direct member geometries of `instance_id` in world coordinates
    /// by applying `instance.transform` (`T(+base_point)`) to each local member.
    pub fn resolve_instance_world_geometry(
        &self,
        instance_id: &ObjectId,
    ) -> Result<Vec<ExactGeometry>, BlockError> {
        let obj = self
            .objects
            .get(instance_id)
            .ok_or(BlockError::ObjectNotFound(*instance_id))?;
        let ExactGeometry::InstanceRef(inst) = &obj.geometry else {
            return Err(BlockError::InvalidGeometry(
                "object is not a block instance".into(),
            ));
        };
        let def = self.definitions.get(&inst.definition_id).ok_or_else(|| {
            BlockError::DefinitionNotFound(format!("{:02x?}", inst.definition_id))
        })?;
        let mut world = Vec::with_capacity(def.members.len());
        for member in &def.members {
            world.push(member.geometry.transformed(&inst.transform)?);
        }
        Ok(world)
    }

    /// Serializes the entire block document into a deterministic byte stream with CRC-32.
    pub fn to_bytes(&self) -> Result<Vec<u8>, BlockError> {
        let mut buf = Vec::new();
        buf.extend_from_slice(BLOCK_STREAM_MAGIC);
        write_u32(&mut buf, BLOCK_STREAM_VERSION);
        write_u64(&mut buf, self.next_id_counter);
        write_u32(
            &mut buf,
            u32::try_from(self.definitions.len())
                .map_err(|_| BlockError::LimitExceeded("definition count overflow".into()))?,
        );
        for def in self.definitions.values() {
            buf.extend_from_slice(&def.id);
            write_str(&mut buf, &def.name)?;
            write_str(&mut buf, &def.metadata.description)?;
            write_str(&mut buf, &def.metadata.url)?;
            write_str(&mut buf, &def.metadata.url_description)?;
            write_u32(
                &mut buf,
                u32::try_from(def.members.len())
                    .map_err(|_| BlockError::LimitExceeded("member count overflow".into()))?,
            );
            for member in &def.members {
                buf.extend_from_slice(&member.original_id);
                write_opt_str(&mut buf, member.name.as_deref())?;
                write_u32(&mut buf, member.layer_index);
                write_geometry(&mut buf, &member.geometry)?;
            }
        }
        write_u32(
            &mut buf,
            u32::try_from(self.objects.len())
                .map_err(|_| BlockError::LimitExceeded("object count overflow".into()))?,
        );
        for obj in self.objects.values() {
            buf.extend_from_slice(&obj.id);
            write_opt_str(&mut buf, obj.name.as_deref())?;
            write_u32(&mut buf, obj.layer_index);
            write_geometry(&mut buf, &obj.geometry)?;
        }
        let checksum = crc32(&buf);
        write_u32(&mut buf, checksum);
        Ok(buf)
    }

    /// Deserializes a byte stream produced by [`BlockDocument::to_bytes`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, BlockError> {
        if bytes.len() < BLOCK_STREAM_MAGIC.len() + 8 {
            return Err(BlockError::CorruptStream("stream too short".into()));
        }
        let payload_len = bytes
            .len()
            .checked_sub(4)
            .ok_or_else(|| BlockError::CorruptStream("missing crc32".into()))?;
        let payload = bytes
            .get(..payload_len)
            .ok_or_else(|| BlockError::CorruptStream("truncated payload".into()))?;
        let crc_bytes: [u8; 4] = bytes
            .get(payload_len..bytes.len())
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| BlockError::CorruptStream("invalid crc32 trailer".into()))?;
        if u32::from_le_bytes(crc_bytes) != crc32(payload) {
            return Err(BlockError::CorruptStream("crc32 mismatch".into()));
        }

        let mut reader = ByteReader {
            data: payload,
            at: 0,
        };
        let magic = reader.take(8)?;
        if magic != BLOCK_STREAM_MAGIC {
            return Err(BlockError::CorruptStream("invalid magic".into()));
        }
        let version = reader.read_u32()?;
        if version != BLOCK_STREAM_VERSION {
            return Err(BlockError::CorruptStream(format!(
                "unsupported version {version}"
            )));
        }
        let next_id_counter = reader.read_u64()?;
        let def_count = reader.read_u32()? as usize;
        if def_count > MAX_DEFINITIONS {
            return Err(BlockError::LimitExceeded(
                "definition count exceeds limit".into(),
            ));
        }
        let mut definitions = BTreeMap::new();
        let mut name_index = BTreeMap::new();
        for _ in 0..def_count {
            let id = reader.read_id()?;
            if id == NIL_ID {
                return Err(BlockError::CorruptStream("nil definition id".into()));
            }
            let raw_name = reader.read_str()?;
            let name = normalize_name(&raw_name)?;
            let description = reader.read_str()?;
            let url = reader.read_str()?;
            let url_description = reader.read_str()?;
            let metadata = BlockMetadata {
                description,
                url,
                url_description,
            };
            metadata.validate()?;
            let member_count = reader.read_u32()? as usize;
            if member_count > MAX_MEMBERS_PER_DEFINITION {
                return Err(BlockError::LimitExceeded(
                    "member count exceeds limit".into(),
                ));
            }
            let mut members = Vec::with_capacity(member_count);
            for _ in 0..member_count {
                let original_id = reader.read_id()?;
                if original_id == NIL_ID {
                    return Err(BlockError::CorruptStream("nil member original id".into()));
                }
                let m_name = reader.read_opt_str()?;
                let layer_index = reader.read_u32()?;
                let geometry = reader.read_geometry()?;
                if !geometry.is_finite() {
                    return Err(BlockError::NonFiniteGeometry("decoded member".into()));
                }
                members.push(BlockMember {
                    original_id,
                    name: m_name,
                    layer_index,
                    geometry,
                });
            }
            let key = name_key(&name);
            if definitions.contains_key(&id) || name_index.contains_key(&key) {
                return Err(BlockError::CorruptStream(
                    "duplicate block definition id or name".into(),
                ));
            }
            name_index.insert(key, id);
            definitions.insert(
                id,
                BlockDefinition {
                    id,
                    name,
                    metadata,
                    members,
                },
            );
        }
        let obj_count = reader.read_u32()? as usize;
        if obj_count > MAX_OBJECTS {
            return Err(BlockError::LimitExceeded(
                "object count exceeds limit".into(),
            ));
        }
        let mut objects = BTreeMap::new();
        for _ in 0..obj_count {
            let id = reader.read_id()?;
            let name = reader.read_opt_str()?;
            let layer_index = reader.read_u32()?;
            let geometry = reader.read_geometry()?;
            let obj = DocumentObject {
                id,
                name,
                layer_index,
                geometry,
            };
            obj.validate()?;
            if let ExactGeometry::InstanceRef(inst) = &obj.geometry {
                if !definitions.contains_key(&inst.definition_id) {
                    return Err(BlockError::CorruptStream(
                        "instance references missing definition".into(),
                    ));
                }
            }
            if objects.insert(id, obj).is_some() {
                return Err(BlockError::CorruptStream("duplicate object id".into()));
            }
        }
        if reader.at != payload.len() {
            return Err(BlockError::CorruptStream("trailing bytes in stream".into()));
        }
        validate_definition_graph(&definitions)?;
        Ok(Self {
            objects,
            definitions,
            name_index,
            next_id_counter,
        })
    }
}

fn validate_definition_graph(
    definitions: &BTreeMap<DefinitionId, BlockDefinition>,
) -> Result<(), BlockError> {
    for def in definitions.values() {
        for member in &def.members {
            if let ExactGeometry::InstanceRef(inst) = &member.geometry {
                if !definitions.contains_key(&inst.definition_id) {
                    return Err(BlockError::CorruptStream(
                        "definition member references missing definition".into(),
                    ));
                }
            }
        }
    }
    // 0 = unvisited, 1 = visiting, 2 = done
    let mut state: BTreeMap<DefinitionId, u8> = BTreeMap::new();
    for &start_id in definitions.keys() {
        if state.get(&start_id).copied().unwrap_or(0) != 0 {
            continue;
        }
        let mut stack: Vec<(DefinitionId, usize)> = vec![(start_id, 0)];
        state.insert(start_id, 1);
        while let Some((node_id, next_idx)) = stack.pop() {
            let Some(def) = definitions.get(&node_id) else {
                continue;
            };
            if let Some(member) = def.members.get(next_idx) {
                stack.push((node_id, next_idx + 1));
                if let ExactGeometry::InstanceRef(inst) = &member.geometry {
                    match state.get(&inst.definition_id).copied().unwrap_or(0) {
                        1 => {
                            return Err(BlockError::CyclicReference {
                                definition_id: node_id,
                                offending_child_id: inst.definition_id,
                            });
                        }
                        0 => {
                            state.insert(inst.definition_id, 1);
                            stack.push((inst.definition_id, 0));
                        }
                        _ => {}
                    }
                }
            } else {
                state.insert(node_id, 2);
            }
        }
    }
    Ok(())
}

fn write_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn write_u64(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn write_f64(buf: &mut Vec<u8>, v: f64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn write_point3(buf: &mut Vec<u8>, p: [f64; 3]) {
    for coord in p {
        write_f64(buf, coord);
    }
}

fn write_str(buf: &mut Vec<u8>, s: &str) -> Result<(), BlockError> {
    check_text(s, "string field")?;
    let len = u32::try_from(s.len())
        .map_err(|_| BlockError::LimitExceeded("string length overflow".into()))?;
    write_u32(buf, len);
    buf.extend_from_slice(s.as_bytes());
    Ok(())
}

fn write_opt_str(buf: &mut Vec<u8>, s: Option<&str>) -> Result<(), BlockError> {
    match s {
        None => buf.push(0),
        Some(text) => {
            buf.push(1);
            write_str(buf, text)?;
        }
    }
    Ok(())
}

fn write_geometry(buf: &mut Vec<u8>, geom: &ExactGeometry) -> Result<(), BlockError> {
    match geom {
        ExactGeometry::Point(p) => {
            buf.push(1);
            write_point3(buf, *p);
        }
        ExactGeometry::Line { start, end } => {
            buf.push(2);
            write_point3(buf, *start);
            write_point3(buf, *end);
        }
        ExactGeometry::Brep(brep) => {
            buf.push(3);
            let face_count = u32::try_from(brep.faces.len())
                .map_err(|_| BlockError::LimitExceeded("brep face count overflow".into()))?;
            write_u32(buf, face_count);
            for face in &brep.faces {
                match &face.surface {
                    ExactSurface::Plane {
                        origin,
                        x_axis,
                        y_axis,
                        normal,
                        u_domain,
                        v_domain,
                    } => {
                        buf.push(1);
                        write_point3(buf, *origin);
                        write_point3(buf, *x_axis);
                        write_point3(buf, *y_axis);
                        write_point3(buf, *normal);
                        write_f64(buf, u_domain[0]);
                        write_f64(buf, u_domain[1]);
                        write_f64(buf, v_domain[0]);
                        write_f64(buf, v_domain[1]);
                    }
                    ExactSurface::Cylinder {
                        origin,
                        axis,
                        x_axis,
                        radius,
                        height,
                    } => {
                        buf.push(2);
                        write_point3(buf, *origin);
                        write_point3(buf, *axis);
                        write_point3(buf, *x_axis);
                        write_f64(buf, *radius);
                        write_f64(buf, *height);
                    }
                    ExactSurface::Sphere { center, radius } => {
                        buf.push(3);
                        write_point3(buf, *center);
                        write_f64(buf, *radius);
                    }
                    ExactSurface::NurbsSurface {
                        degree_u,
                        degree_v,
                        count_u,
                        count_v,
                        knots_u,
                        knots_v,
                        control_points,
                    } => {
                        buf.push(4);
                        buf.push(*degree_u);
                        buf.push(*degree_v);
                        write_u32(buf, *count_u);
                        write_u32(buf, *count_v);
                        let ku_len = u32::try_from(knots_u.len()).map_err(|_| {
                            BlockError::LimitExceeded("nurbs knots_u overflow".into())
                        })?;
                        write_u32(buf, ku_len);
                        for k in knots_u {
                            write_f64(buf, *k);
                        }
                        let kv_len = u32::try_from(knots_v.len()).map_err(|_| {
                            BlockError::LimitExceeded("nurbs knots_v overflow".into())
                        })?;
                        write_u32(buf, kv_len);
                        for k in knots_v {
                            write_f64(buf, *k);
                        }
                        let cp_count = u32::try_from(control_points.len())
                            .map_err(|_| BlockError::LimitExceeded("nurbs cp overflow".into()))?;
                        write_u32(buf, cp_count);
                        for cp in control_points {
                            for v in *cp {
                                write_f64(buf, v);
                            }
                        }
                    }
                }
                match &face.boundary {
                    ExactFaceBoundary::PlanarRect { u_domain, v_domain } => {
                        buf.push(1);
                        write_f64(buf, u_domain[0]);
                        write_f64(buf, u_domain[1]);
                        write_f64(buf, v_domain[0]);
                        write_f64(buf, v_domain[1]);
                    }
                    ExactFaceBoundary::PlanarCircle { center_uv, radius } => {
                        buf.push(2);
                        write_f64(buf, center_uv[0]);
                        write_f64(buf, center_uv[1]);
                        write_f64(buf, *radius);
                    }
                    ExactFaceBoundary::CylinderBand { radius, height } => {
                        buf.push(3);
                        write_f64(buf, *radius);
                        write_f64(buf, *height);
                    }
                    ExactFaceBoundary::FullSphere { radius } => {
                        buf.push(4);
                        write_f64(buf, *radius);
                    }
                    ExactFaceBoundary::NurbsPatch => {
                        buf.push(5);
                    }
                }
            }
        }
        ExactGeometry::InstanceRef(inst) => {
            buf.push(4);
            buf.extend_from_slice(&inst.definition_id);
            for row in inst.transform.rows {
                for entry in row {
                    write_f64(buf, entry);
                }
            }
        }
    }
    Ok(())
}

struct ByteReader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> ByteReader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], BlockError> {
        let end = self
            .at
            .checked_add(n)
            .ok_or_else(|| BlockError::CorruptStream("offset overflow".into()))?;
        let slice = self
            .data
            .get(self.at..end)
            .ok_or_else(|| BlockError::CorruptStream("unexpected end of stream".into()))?;
        self.at = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, BlockError> {
        let bytes = self.take(1)?;
        bytes
            .first()
            .copied()
            .ok_or_else(|| BlockError::CorruptStream("unexpected end of stream".into()))
    }

    fn read_u32(&mut self) -> Result<u32, BlockError> {
        let arr: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| BlockError::CorruptStream("truncated u32".into()))?;
        Ok(u32::from_le_bytes(arr))
    }

    fn read_u64(&mut self) -> Result<u64, BlockError> {
        let arr: [u8; 8] = self
            .take(8)?
            .try_into()
            .map_err(|_| BlockError::CorruptStream("truncated u64".into()))?;
        Ok(u64::from_le_bytes(arr))
    }

    fn read_f64(&mut self) -> Result<f64, BlockError> {
        let arr: [u8; 8] = self
            .take(8)?
            .try_into()
            .map_err(|_| BlockError::CorruptStream("truncated f64".into()))?;
        let val = f64::from_le_bytes(arr);
        if !val.is_finite() {
            return Err(BlockError::NonFiniteGeometry("decoded f64".into()));
        }
        Ok(val)
    }

    fn read_id(&mut self) -> Result<[u8; 16], BlockError> {
        let arr: [u8; 16] = self
            .take(16)?
            .try_into()
            .map_err(|_| BlockError::CorruptStream("truncated 16-byte id".into()))?;
        Ok(arr)
    }

    fn read_point3(&mut self) -> Result<[f64; 3], BlockError> {
        Ok([self.read_f64()?, self.read_f64()?, self.read_f64()?])
    }

    fn read_str(&mut self) -> Result<String, BlockError> {
        let len = self.read_u32()? as usize;
        if len > MAX_TEXT_BYTES {
            return Err(BlockError::LimitExceeded(
                "decoded string exceeds limit".into(),
            ));
        }
        let raw = self.take(len)?;
        let text = std::str::from_utf8(raw)
            .map_err(|_| BlockError::CorruptStream("invalid UTF-8 string".into()))?;
        check_text(text, "decoded string")?;
        Ok(text.to_owned())
    }

    fn read_opt_str(&mut self) -> Result<Option<String>, BlockError> {
        match self.read_u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.read_str()?)),
            _ => Err(BlockError::CorruptStream(
                "invalid optional string tag".into(),
            )),
        }
    }

    fn read_geometry(&mut self) -> Result<ExactGeometry, BlockError> {
        match self.read_u8()? {
            1 => Ok(ExactGeometry::Point(self.read_point3()?)),
            2 => Ok(ExactGeometry::Line {
                start: self.read_point3()?,
                end: self.read_point3()?,
            }),
            3 => {
                let face_count = self.read_u32()? as usize;
                if face_count == 0 || face_count > MAX_FACES_PER_BREP {
                    return Err(BlockError::CorruptStream("invalid brep face count".into()));
                }
                let mut faces = Vec::with_capacity(face_count);
                for _ in 0..face_count {
                    let surface = match self.read_u8()? {
                        1 => ExactSurface::Plane {
                            origin: self.read_point3()?,
                            x_axis: self.read_point3()?,
                            y_axis: self.read_point3()?,
                            normal: self.read_point3()?,
                            u_domain: [self.read_f64()?, self.read_f64()?],
                            v_domain: [self.read_f64()?, self.read_f64()?],
                        },
                        2 => ExactSurface::Cylinder {
                            origin: self.read_point3()?,
                            axis: self.read_point3()?,
                            x_axis: self.read_point3()?,
                            radius: self.read_f64()?,
                            height: self.read_f64()?,
                        },
                        3 => ExactSurface::Sphere {
                            center: self.read_point3()?,
                            radius: self.read_f64()?,
                        },
                        4 => {
                            let degree_u = self.read_u8()?;
                            let degree_v = self.read_u8()?;
                            let count_u = self.read_u32()?;
                            let count_v = self.read_u32()?;
                            let ku_len = self.read_u32()? as usize;
                            if ku_len > MAX_CONTROL_POINTS {
                                return Err(BlockError::LimitExceeded(
                                    "nurbs knot vector exceeds limit".into(),
                                ));
                            }
                            let mut knots_u = Vec::with_capacity(ku_len);
                            for _ in 0..ku_len {
                                knots_u.push(self.read_f64()?);
                            }
                            let kv_len = self.read_u32()? as usize;
                            if kv_len > MAX_CONTROL_POINTS {
                                return Err(BlockError::LimitExceeded(
                                    "nurbs knot vector exceeds limit".into(),
                                ));
                            }
                            let mut knots_v = Vec::with_capacity(kv_len);
                            for _ in 0..kv_len {
                                knots_v.push(self.read_f64()?);
                            }
                            let cp_count = self.read_u32()? as usize;
                            if cp_count > MAX_CONTROL_POINTS {
                                return Err(BlockError::LimitExceeded(
                                    "nurbs control point count exceeds limit".into(),
                                ));
                            }
                            let mut control_points = Vec::with_capacity(cp_count);
                            for _ in 0..cp_count {
                                control_points.push([
                                    self.read_f64()?,
                                    self.read_f64()?,
                                    self.read_f64()?,
                                    self.read_f64()?,
                                ]);
                            }
                            ExactSurface::NurbsSurface {
                                degree_u,
                                degree_v,
                                count_u,
                                count_v,
                                knots_u,
                                knots_v,
                                control_points,
                            }
                        }
                        _ => return Err(BlockError::CorruptStream("unknown surface tag".into())),
                    };
                    let boundary = match self.read_u8()? {
                        1 => ExactFaceBoundary::PlanarRect {
                            u_domain: [self.read_f64()?, self.read_f64()?],
                            v_domain: [self.read_f64()?, self.read_f64()?],
                        },
                        2 => ExactFaceBoundary::PlanarCircle {
                            center_uv: [self.read_f64()?, self.read_f64()?],
                            radius: self.read_f64()?,
                        },
                        3 => ExactFaceBoundary::CylinderBand {
                            radius: self.read_f64()?,
                            height: self.read_f64()?,
                        },
                        4 => ExactFaceBoundary::FullSphere {
                            radius: self.read_f64()?,
                        },
                        5 => ExactFaceBoundary::NurbsPatch,
                        _ => return Err(BlockError::CorruptStream("unknown boundary tag".into())),
                    };
                    faces.push(ExactFace { surface, boundary });
                }
                Ok(ExactGeometry::Brep(ExactBrep { faces }))
            }
            4 => {
                let definition_id = self.read_id()?;
                let mut rows = [[0.0; 4]; 4];
                for row in &mut rows {
                    for entry in row.iter_mut() {
                        *entry = self.read_f64()?;
                    }
                }
                Ok(ExactGeometry::InstanceRef(BlockInstance {
                    definition_id,
                    transform: Transform4x4 { rows },
                }))
            }
            _ => Err(BlockError::CorruptStream("unknown geometry tag".into())),
        }
    }
}
