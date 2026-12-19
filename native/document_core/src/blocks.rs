// SPDX-License-Identifier: GPL-3.0-or-later

//! Shared document block table model: block definitions, block instances,
//! non-instance object records, affine 4x4 transforms with TRS decomposition
//! and scale reset, deterministic name folding/sorting, and bounded cycle
//! detection.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Identifier for a document object (block instance, non-instance geometry, or member).
pub type ObjectId = u64;

/// Identifier for a block definition in a [`BlockTable`].
pub type BlockDefinitionId = u64;

/// Identifier for a document layer.
pub type LayerId = u64;

/// Identifier for a document group.
pub type GroupId = u64;

/// Sentinel zero identifier; never valid for stored objects, definitions, layers, or groups.
pub const NIL_ID: u64 = 0;

/// Maximum number of block definitions admitted by a [`BlockTable`].
pub const MAX_BLOCK_DEFINITIONS: usize = 65_536;

/// Maximum total top-level objects (instances + non-instances) admitted by a [`BlockTable`].
pub const MAX_BLOCK_OBJECTS: usize = 1_048_576;

/// Maximum number of members in a single [`BlockDefinition`] (and max groups per instance).
pub const MAX_BLOCK_MEMBERS: usize = 65_536;

/// Maximum UTF-8 byte length of a normalized block definition name.
pub const MAX_BLOCK_NAME_BYTES: usize = 256;

/// Maximum UTF-8 byte length of description, URL, or link-path metadata fields.
pub const MAX_BLOCK_DESCRIPTION_BYTES: usize = 4096;

/// Maximum allowed nesting depth for nested block instances.
pub const MAX_NESTING_DEPTH: usize = 64;

/// Tolerance below which a 3x3 determinant or column norm is treated as singular.
pub const SINGULAR_TOLERANCE: f64 = 1e-12;

/// Tolerance for checking column unit length and mutual orthogonality in TRS decomposition.
pub const ORTHOGONALITY_TOLERANCE: f64 = 1e-6;

/// Tolerance for classifying scale components as uniform vs non-uniform.
pub const SCALE_MATCH_TOLERANCE: f64 = 1e-6;

/// Explicit refusal reasons returned by block table and transform operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockError {
    /// A required identifier was [`NIL_ID`] (`0`).
    NilId,
    /// A definition name was empty, whitespace-only, contained control characters, or exceeded [`MAX_BLOCK_NAME_BYTES`].
    InvalidName,
    /// A definition name collided (case-insensitively) with an existing definition.
    DuplicateName,
    /// An identifier already existed in the target table or member list.
    DuplicateId,
    /// No block definition exists with the requested identifier.
    DefinitionNotFound,
    /// No block instance or non-instance object exists with the requested identifier.
    InstanceNotFound,
    /// A block definition cannot be removed because top-level or nested instances still reference it.
    DefinitionInUse,
    /// Adding or updating a nested block member would introduce a cyclic dependency.
    CycleDetected,
    /// Adding or updating a nested block member would exceed [`MAX_NESTING_DEPTH`].
    NestingDepthExceeded,
    /// A table, member list, or metadata text field exceeded its configured capacity bound.
    CapacityExceeded,
    /// A transform matrix or point contained non-finite values or a non-affine bottom row `[0, 0, 0, 1]`.
    InvalidTransform,
    /// A transform matrix was singular (non-invertible) within [`SINGULAR_TOLERANCE`].
    SingularTransform,
    /// A transform matrix contained shear or non-orthogonal axes beyond [`ORTHOGONALITY_TOLERANCE`].
    NonOrthogonalTransform,
    /// A mirror plane normal was non-finite or too close to zero length.
    InvalidMirrorNormal,
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NilId => write!(f, "identifier must not be nil (0)"),
            Self::InvalidName => write!(f, "block definition name is invalid"),
            Self::DuplicateName => write!(f, "block definition name already exists"),
            Self::DuplicateId => write!(f, "identifier already exists"),
            Self::DefinitionNotFound => write!(f, "block definition was not found"),
            Self::InstanceNotFound => write!(f, "block object was not found"),
            Self::DefinitionInUse => write!(f, "block definition is still in use"),
            Self::CycleDetected => write!(f, "nested block reference would create a cycle"),
            Self::NestingDepthExceeded => {
                write!(f, "nested block reference exceeds maximum nesting depth")
            }
            Self::CapacityExceeded => write!(f, "block table capacity bound exceeded"),
            Self::InvalidTransform => write!(f, "transform is non-finite or non-affine"),
            Self::SingularTransform => write!(f, "transform is singular"),
            Self::NonOrthogonalTransform => {
                write!(f, "transform contains shear or non-orthogonal axes")
            }
            Self::InvalidMirrorNormal => write!(f, "mirror plane normal is invalid"),
        }
    }
}

impl std::error::Error for BlockError {}

/// Selection-eligibility state of a document object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectState {
    Normal,
    Hidden,
    Locked,
}

impl ObjectState {
    /// Returns `true` only when the object is selectable (`Normal`).
    pub fn is_selectable(self) -> bool {
        matches!(self, Self::Normal)
    }
}

/// Storage linkage mode for a block definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockLinkMode {
    Embedded,
    EmbeddedAndLinked,
    Linked,
}

/// Exact geometry category of a non-instance object or geometry member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberGeometryKind {
    Point,
    Curve,
    Surface,
    Polysurface,
    Solid,
    SubD,
    Mesh,
    Annotation,
    Other,
}

/// Kind-specific payload of a [`BlockMember`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BlockMemberKind {
    Geometry {
        object_id: ObjectId,
        kind: MemberGeometryKind,
    },
    NestedInstance {
        instance_id: ObjectId,
        definition_id: BlockDefinitionId,
        transform: AffineTransform4x4,
    },
}

/// One member inside a [`BlockDefinition`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockMember {
    pub id: ObjectId,
    pub layer_id: LayerId,
    pub kind: BlockMemberKind,
}

/// Definition record stored in [`BlockTable`].
#[derive(Clone, Debug, PartialEq)]
pub struct BlockDefinition {
    pub id: BlockDefinitionId,
    pub name: String,
    pub description: String,
    pub url: String,
    pub url_description: String,
    pub base_point: [f64; 3],
    pub link_mode: BlockLinkMode,
    pub link_path: Option<String>,
    pub members: Vec<BlockMember>,
}

/// Top-level block instance placed in the document.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockInstance {
    pub id: ObjectId,
    pub definition_id: BlockDefinitionId,
    pub transform: AffineTransform4x4,
    pub layer_id: LayerId,
    pub state: ObjectState,
    pub group_ids: Vec<GroupId>,
}

/// Top-level non-instance object tracked alongside block instances.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NonInstanceObject {
    pub id: ObjectId,
    pub layer_id: LayerId,
    pub state: ObjectState,
    pub kind: MemberGeometryKind,
}

/// Scale reset filter mode for [`AffineTransform4x4::reset_scale`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetScaleMode {
    /// Reset only transforms whose three axis scales are equal within [`SCALE_MATCH_TOLERANCE`].
    Uniform,
    /// Reset only transforms whose three axis scales differ beyond [`SCALE_MATCH_TOLERANCE`].
    NonUniform,
    /// Reset all non-unit transforms regardless of uniformity.
    All,
}

/// Translation-Rotation-Scale decomposition of an orthogonal-axis affine transform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrsDecomposition {
    pub translation: [f64; 3],
    /// Orthogonal 3x3 frame (`Q^T Q = I`), retaining improper orientation (`det = -1`) for mirrors.
    pub rotation: [[f64; 3]; 3],
    /// Positive axis scale magnitudes `[sx, sy, sz]`.
    pub scale: [f64; 3],
    /// Determinant of the original upper-left 3x3 linear matrix.
    pub det3x3: f64,
}

impl TrsDecomposition {
    /// Returns `true` when the decomposed linear part is mirrored (`det3x3 < 0.0`).
    pub fn is_mirrored(&self) -> bool {
        is_mirrored_determinant(self.det3x3)
    }

    /// Returns `true` when all three axis scale magnitudes match within `tol`.
    pub fn is_uniform_scale(&self, tol: f64) -> bool {
        if !tol.is_finite() || tol < 0.0 {
            return false;
        }
        let [s0, s1, s2] = self.scale;
        let a0 = s0.abs();
        let a1 = s1.abs();
        let a2 = s2.abs();
        (a0 - a1).abs() <= tol && (a1 - a2).abs() <= tol && (a0 - a2).abs() <= tol
    }

    /// Returns `true` when all three axis scale magnitudes are within `tol` of `1.0`.
    pub fn is_unit_scale(&self, tol: f64) -> bool {
        if !tol.is_finite() || tol < 0.0 {
            return false;
        }
        let [s0, s1, s2] = self.scale;
        (s0.abs() - 1.0).abs() <= tol
            && (s1.abs() - 1.0).abs() <= tol
            && (s2.abs() - 1.0).abs() <= tol
    }
}

/// Row-major 4x4 affine transform matrix with bottom row `[0, 0, 0, 1]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AffineTransform4x4 {
    pub rows: [[f64; 4]; 4],
}

impl AffineTransform4x4 {
    /// Identity 4x4 affine transform.
    pub const IDENTITY: Self = Self {
        rows: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };

    /// Validates that all 16 entries are finite and the bottom row is `[0, 0, 0, 1]`.
    pub fn validate(&self) -> Result<(), BlockError> {
        let [r0, r1, r2, [r30, r31, r32, r33]] = self.rows;
        for row in [r0, r1, r2] {
            for value in row {
                if !value.is_finite() {
                    return Err(BlockError::InvalidTransform);
                }
            }
        }
        if !r30.is_finite() || !r31.is_finite() || !r32.is_finite() || !r33.is_finite() {
            return Err(BlockError::InvalidTransform);
        }
        if r30 != 0.0 || r31 != 0.0 || r32 != 0.0 || r33 != 1.0 {
            return Err(BlockError::InvalidTransform);
        }
        Ok(())
    }

    /// Constructs and validates an affine transform from row-major `[[f64; 4]; 4]`.
    pub fn from_rows(rows: [[f64; 4]; 4]) -> Result<Self, BlockError> {
        let transform = Self { rows };
        transform.validate()?;
        Ok(transform)
    }

    /// Constructs and validates an affine transform from a 16-element row-major slice.
    pub fn from_row_major_slice(slice: &[f64]) -> Result<Self, BlockError> {
        if slice.len() != 16 {
            return Err(BlockError::InvalidTransform);
        }
        let rows = [
            [
                *slice.first().ok_or(BlockError::InvalidTransform)?,
                *slice.get(1).ok_or(BlockError::InvalidTransform)?,
                *slice.get(2).ok_or(BlockError::InvalidTransform)?,
                *slice.get(3).ok_or(BlockError::InvalidTransform)?,
            ],
            [
                *slice.get(4).ok_or(BlockError::InvalidTransform)?,
                *slice.get(5).ok_or(BlockError::InvalidTransform)?,
                *slice.get(6).ok_or(BlockError::InvalidTransform)?,
                *slice.get(7).ok_or(BlockError::InvalidTransform)?,
            ],
            [
                *slice.get(8).ok_or(BlockError::InvalidTransform)?,
                *slice.get(9).ok_or(BlockError::InvalidTransform)?,
                *slice.get(10).ok_or(BlockError::InvalidTransform)?,
                *slice.get(11).ok_or(BlockError::InvalidTransform)?,
            ],
            [
                *slice.get(12).ok_or(BlockError::InvalidTransform)?,
                *slice.get(13).ok_or(BlockError::InvalidTransform)?,
                *slice.get(14).ok_or(BlockError::InvalidTransform)?,
                *slice.get(15).ok_or(BlockError::InvalidTransform)?,
            ],
        ];
        Self::from_rows(rows)
    }

    /// Returns the 16 matrix entries flattened in row-major order.
    pub fn to_row_major(&self) -> [f64; 16] {
        let [[a00, a01, a02, a03], [a10, a11, a12, a13], [a20, a21, a22, a23], [a30, a31, a32, a33]] =
            self.rows;
        [
            a00, a01, a02, a03, a10, a11, a12, a13, a20, a21, a22, a23, a30, a31, a32, a33,
        ]
    }

    /// Builds a pure translation transform.
    pub fn translation(dx: f64, dy: f64, dz: f64) -> Result<Self, BlockError> {
        Self::from_rows([
            [1.0, 0.0, 0.0, dx],
            [0.0, 1.0, 0.0, dy],
            [0.0, 0.0, 1.0, dz],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    /// Builds a diagonal axis scaling transform about the origin.
    pub fn scale(sx: f64, sy: f64, sz: f64) -> Result<Self, BlockError> {
        Self::from_rows([
            [sx, 0.0, 0.0, 0.0],
            [0.0, sy, 0.0, 0.0],
            [0.0, 0.0, sz, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    /// Builds a right-handed rotation around the X axis by `angle_radians`.
    pub fn rotation_x(angle_radians: f64) -> Result<Self, BlockError> {
        if !angle_radians.is_finite() {
            return Err(BlockError::InvalidTransform);
        }
        let (s, c) = angle_radians.sin_cos();
        Self::from_rows([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, c, -s, 0.0],
            [0.0, s, c, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    /// Builds a right-handed rotation around the Y axis by `angle_radians`.
    pub fn rotation_y(angle_radians: f64) -> Result<Self, BlockError> {
        if !angle_radians.is_finite() {
            return Err(BlockError::InvalidTransform);
        }
        let (s, c) = angle_radians.sin_cos();
        Self::from_rows([
            [c, 0.0, s, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [-s, 0.0, c, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    /// Builds a right-handed rotation around the Z axis by `angle_radians`.
    pub fn rotation_z(angle_radians: f64) -> Result<Self, BlockError> {
        if !angle_radians.is_finite() {
            return Err(BlockError::InvalidTransform);
        }
        let (s, c) = angle_radians.sin_cos();
        Self::from_rows([
            [c, -s, 0.0, 0.0],
            [s, c, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    /// Builds a Householder reflection across the plane through the origin with the given `normal`.
    pub fn mirror_plane_through_origin(normal: [f64; 3]) -> Result<Self, BlockError> {
        let [nx, ny, nz] = normal;
        if !nx.is_finite() || !ny.is_finite() || !nz.is_finite() {
            return Err(BlockError::InvalidMirrorNormal);
        }
        let norm_sq = nx * nx + ny * ny + nz * nz;
        if !norm_sq.is_finite() || norm_sq <= SINGULAR_TOLERANCE * SINGULAR_TOLERANCE {
            return Err(BlockError::InvalidMirrorNormal);
        }
        let inv_norm = norm_sq.sqrt().recip();
        let ux = nx * inv_norm;
        let uy = ny * inv_norm;
        let uz = nz * inv_norm;
        Self::from_rows([
            [1.0 - 2.0 * ux * ux, -2.0 * ux * uy, -2.0 * ux * uz, 0.0],
            [-2.0 * uy * ux, 1.0 - 2.0 * uy * uy, -2.0 * uy * uz, 0.0],
            [-2.0 * uz * ux, -2.0 * uz * uy, 1.0 - 2.0 * uz * uz, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    /// Composes `self * other` (applies `other` first, then `self`).
    pub fn compose(&self, other: &Self) -> Result<Self, BlockError> {
        self.validate()?;
        other.validate()?;
        let [[a00, a01, a02, a03], [a10, a11, a12, a13], [a20, a21, a22, a23], _] = self.rows;
        let [[b00, b01, b02, b03], [b10, b11, b12, b13], [b20, b21, b22, b23], _] = other.rows;

        Self::from_rows([
            [
                a00 * b00 + a01 * b10 + a02 * b20,
                a00 * b01 + a01 * b11 + a02 * b21,
                a00 * b02 + a01 * b12 + a02 * b22,
                a00 * b03 + a01 * b13 + a02 * b23 + a03,
            ],
            [
                a10 * b00 + a11 * b10 + a12 * b20,
                a10 * b01 + a11 * b11 + a12 * b21,
                a10 * b02 + a11 * b12 + a12 * b22,
                a10 * b03 + a11 * b13 + a12 * b23 + a13,
            ],
            [
                a20 * b00 + a21 * b10 + a22 * b20,
                a20 * b01 + a21 * b11 + a22 * b21,
                a20 * b02 + a21 * b12 + a22 * b22,
                a20 * b03 + a21 * b13 + a22 * b23 + a23,
            ],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    /// Transforms a 3D point `[x, y, z]` (including translation).
    pub fn transform_point(&self, point: [f64; 3]) -> Result<[f64; 3], BlockError> {
        self.validate()?;
        let [px, py, pz] = point;
        if !px.is_finite() || !py.is_finite() || !pz.is_finite() {
            return Err(BlockError::InvalidTransform);
        }
        let [[a00, a01, a02, a03], [a10, a11, a12, a13], [a20, a21, a22, a23], _] = self.rows;
        let ox = a00 * px + a01 * py + a02 * pz + a03;
        let oy = a10 * px + a11 * py + a12 * pz + a13;
        let oz = a20 * px + a21 * py + a22 * pz + a23;
        if !ox.is_finite() || !oy.is_finite() || !oz.is_finite() {
            return Err(BlockError::InvalidTransform);
        }
        Ok([ox, oy, oz])
    }

    /// Transforms a 3D direction vector `[vx, vy, vz]` (linear 3x3 part only, no translation).
    pub fn transform_vector(&self, vector: [f64; 3]) -> Result<[f64; 3], BlockError> {
        self.validate()?;
        let [vx, vy, vz] = vector;
        if !vx.is_finite() || !vy.is_finite() || !vz.is_finite() {
            return Err(BlockError::InvalidTransform);
        }
        let [[a00, a01, a02, _], [a10, a11, a12, _], [a20, a21, a22, _], _] = self.rows;
        let ox = a00 * vx + a01 * vy + a02 * vz;
        let oy = a10 * vx + a11 * vy + a12 * vz;
        let oz = a20 * vx + a21 * vy + a22 * vz;
        if !ox.is_finite() || !oy.is_finite() || !oz.is_finite() {
            return Err(BlockError::InvalidTransform);
        }
        Ok([ox, oy, oz])
    }

    /// Returns the determinant of the upper-left 3x3 linear submatrix.
    pub fn det3x3(&self) -> f64 {
        let [[a00, a01, a02, _], [a10, a11, a12, _], [a20, a21, a22, _], _] = self.rows;
        det_3x3(&[[a00, a01, a02], [a10, a11, a12], [a20, a21, a22]])
    }

    /// Returns `true` when the transform is valid and orientation-reversing (`det3x3 < 0.0`).
    pub fn is_mirrored(&self) -> bool {
        self.validate().is_ok() && is_mirrored_determinant(self.det3x3())
    }

    /// Returns `true` when the transform is invalid or `|det3x3| <= tol`.
    pub fn is_singular(&self, tol: f64) -> bool {
        if self.validate().is_err() || !tol.is_finite() || tol < 0.0 {
            return true;
        }
        let det = self.det3x3();
        !det.is_finite() || det.abs() <= tol
    }

    /// Computes the exact affine inverse, refusing invalid or singular matrices.
    pub fn inverse(&self) -> Result<Self, BlockError> {
        self.validate()?;
        let [[a00, a01, a02, a03], [a10, a11, a12, a13], [a20, a21, a22, a23], _] = self.rows;
        let det = self.det3x3();
        if !det.is_finite() || det.abs() <= SINGULAR_TOLERANCE {
            return Err(BlockError::SingularTransform);
        }
        let inv_det = det.recip();
        if !inv_det.is_finite() {
            return Err(BlockError::SingularTransform);
        }

        let i00 = (a11 * a22 - a12 * a21) * inv_det;
        let i01 = (a02 * a21 - a01 * a22) * inv_det;
        let i02 = (a01 * a12 - a02 * a11) * inv_det;

        let i10 = (a12 * a20 - a10 * a22) * inv_det;
        let i11 = (a00 * a22 - a02 * a20) * inv_det;
        let i12 = (a02 * a10 - a00 * a12) * inv_det;

        let i20 = (a10 * a21 - a11 * a20) * inv_det;
        let i21 = (a01 * a20 - a00 * a21) * inv_det;
        let i22 = (a00 * a11 - a01 * a10) * inv_det;

        let tx = -(i00 * a03 + i01 * a13 + i02 * a23);
        let ty = -(i10 * a03 + i11 * a13 + i12 * a23);
        let tz = -(i20 * a03 + i21 * a13 + i22 * a23);

        Self::from_rows([
            [i00, i01, i02, tx],
            [i10, i11, i12, ty],
            [i20, i21, i22, tz],
            [0.0, 0.0, 0.0, 1.0],
        ])
        .map_err(|_| BlockError::SingularTransform)
    }

    /// Returns `true` when `tol >= 0` is finite and all 16 finite entries agree within `tol`.
    pub fn approx_eq(&self, other: &Self, tol: f64) -> bool {
        if !tol.is_finite() || tol < 0.0 {
            return false;
        }
        let a = self.to_row_major();
        let b = other.to_row_major();
        a.iter()
            .zip(b.iter())
            .all(|(x, y)| x.is_finite() && y.is_finite() && (*x - *y).abs() <= tol)
    }

    /// Returns `true` when all 16 entries have identical IEEE-754 bit patterns.
    pub fn bit_eq(&self, other: &Self) -> bool {
        let a = self.to_row_major();
        let b = other.to_row_major();
        a.iter()
            .zip(b.iter())
            .all(|(x, y)| x.to_bits() == y.to_bits())
    }

    /// Decomposes an orthogonal-axis affine transform into translation, orthogonal frame, and scale.
    pub fn decompose_trs(&self) -> Result<TrsDecomposition, BlockError> {
        self.validate()?;
        let det = self.det3x3();
        if !det.is_finite() || det.abs() <= SINGULAR_TOLERANCE {
            return Err(BlockError::SingularTransform);
        }

        let [[a00, a01, a02, tx], [a10, a11, a12, ty], [a20, a21, a22, tz], _] = self.rows;
        let c0 = [a00, a10, a20];
        let c1 = [a01, a11, a21];
        let c2 = [a02, a12, a22];

        let s0 = vec3_norm(c0);
        let s1 = vec3_norm(c1);
        let s2 = vec3_norm(c2);
        if !s0.is_finite()
            || !s1.is_finite()
            || !s2.is_finite()
            || s0 <= SINGULAR_TOLERANCE
            || s1 <= SINGULAR_TOLERANCE
            || s2 <= SINGULAR_TOLERANCE
        {
            return Err(BlockError::SingularTransform);
        }

        let u0 = vec3_scale(c0, s0.recip());
        let u1 = vec3_scale(c1, s1.recip());
        let u2 = vec3_scale(c2, s2.recip());

        if vec3_dot(u0, u1).abs() > ORTHOGONALITY_TOLERANCE
            || vec3_dot(u0, u2).abs() > ORTHOGONALITY_TOLERANCE
            || vec3_dot(u1, u2).abs() > ORTHOGONALITY_TOLERANCE
        {
            return Err(BlockError::NonOrthogonalTransform);
        }

        let [u0x, u0y, u0z] = u0;
        let [u1x, u1y, u1z] = u1;
        let [u2x, u2y, u2z] = u2;
        let rotation = [[u0x, u1x, u2x], [u0y, u1y, u2y], [u0z, u1z, u2z]];

        Ok(TrsDecomposition {
            translation: [tx, ty, tz],
            rotation,
            scale: [s0, s1, s2],
            det3x3: det,
        })
    }

    /// Recomposes a 4x4 affine transform from a validated [`TrsDecomposition`].
    pub fn compose_trs(trs: &TrsDecomposition) -> Result<Self, BlockError> {
        let [tx, ty, tz] = trs.translation;
        let [sx, sy, sz] = trs.scale;
        if !tx.is_finite()
            || !ty.is_finite()
            || !tz.is_finite()
            || !sx.is_finite()
            || !sy.is_finite()
            || !sz.is_finite()
        {
            return Err(BlockError::InvalidTransform);
        }
        if sx.abs() <= SINGULAR_TOLERANCE
            || sy.abs() <= SINGULAR_TOLERANCE
            || sz.abs() <= SINGULAR_TOLERANCE
        {
            return Err(BlockError::SingularTransform);
        }

        let [[r00, r01, r02], [r10, r11, r12], [r20, r21, r22]] = trs.rotation;
        for v in [r00, r01, r02, r10, r11, r12, r20, r21, r22] {
            if !v.is_finite() {
                return Err(BlockError::InvalidTransform);
            }
        }
        let u0 = [r00, r10, r20];
        let u1 = [r01, r11, r21];
        let u2 = [r02, r12, r22];
        if (vec3_norm(u0) - 1.0).abs() > ORTHOGONALITY_TOLERANCE
            || (vec3_norm(u1) - 1.0).abs() > ORTHOGONALITY_TOLERANCE
            || (vec3_norm(u2) - 1.0).abs() > ORTHOGONALITY_TOLERANCE
            || vec3_dot(u0, u1).abs() > ORTHOGONALITY_TOLERANCE
            || vec3_dot(u0, u2).abs() > ORTHOGONALITY_TOLERANCE
            || vec3_dot(u1, u2).abs() > ORTHOGONALITY_TOLERANCE
        {
            return Err(BlockError::NonOrthogonalTransform);
        }
        if det_3x3(&trs.rotation).abs() <= SINGULAR_TOLERANCE {
            return Err(BlockError::SingularTransform);
        }

        Self::from_rows([
            [r00 * sx, r01 * sy, r02 * sz, tx],
            [r10 * sx, r11 * sy, r12 * sz, ty],
            [r20 * sx, r21 * sy, r22 * sz, tz],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    /// Resets axis scale magnitudes to `1.0` according to `mode`, preserving translation,
    /// orthogonal orientation, and reflection sign.
    pub fn reset_scale(&self, mode: ResetScaleMode) -> Result<Self, BlockError> {
        let trs = self.decompose_trs()?;
        if trs.is_unit_scale(SINGULAR_TOLERANCE) {
            return Ok(*self);
        }
        let is_uniform = trs.is_uniform_scale(SCALE_MATCH_TOLERANCE);
        let should_reset = match mode {
            ResetScaleMode::All => true,
            ResetScaleMode::Uniform => is_uniform,
            ResetScaleMode::NonUniform => !is_uniform,
        };
        if !should_reset {
            return Ok(*self);
        }

        let reset = TrsDecomposition {
            translation: trs.translation,
            rotation: trs.rotation,
            scale: [1.0, 1.0, 1.0],
            det3x3: det_3x3(&trs.rotation),
        };
        Self::compose_trs(&reset)
    }
}

/// Returns `true` when `det` is finite and strictly negative (`det < 0.0`).
pub fn is_mirrored_determinant(det: f64) -> bool {
    det.is_finite() && det < 0.0
}

fn det_3x3(m: &[[f64; 3]; 3]) -> f64 {
    let [[a00, a01, a02], [a10, a11, a12], [a20, a21, a22]] = *m;
    a00 * (a11 * a22 - a12 * a21) - a01 * (a10 * a22 - a12 * a20) + a02 * (a10 * a21 - a11 * a20)
}

fn vec3_dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    let [ax, ay, az] = a;
    let [bx, by, bz] = b;
    ax * bx + ay * by + az * bz
}

fn vec3_norm(v: [f64; 3]) -> f64 {
    vec3_dot(v, v).sqrt()
}

fn vec3_scale(v: [f64; 3], factor: f64) -> [f64; 3] {
    let [vx, vy, vz] = v;
    [vx * factor, vy * factor, vz * factor]
}

/// Trims and validates a block definition name.
///
/// Rejects empty/whitespace-only strings, control characters, and names exceeding
/// [`MAX_BLOCK_NAME_BYTES`].
pub fn normalize_definition_name(name: &str) -> Result<String, BlockError> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_control)
        || trimmed.len() > MAX_BLOCK_NAME_BYTES
    {
        return Err(BlockError::InvalidName);
    }
    Ok(trimmed.to_string())
}

/// Returns the canonical case-insensitive lookup key for a definition name.
pub fn fold_definition_name(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Matches `text` against `pattern` case-insensitively with `*` (zero or more chars) and `?` (one char).
///
/// Uses an iterative linear two-pointer scan with no backtracking blowup.
pub fn wildcard_match_case_insensitive(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
    let txt: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();

    let mut pi: usize = 0;
    let mut ti: usize = 0;
    let mut star_pi: Option<usize> = None;
    let mut match_ti: usize = 0;

    while ti < txt.len() {
        let p_ch = pat.get(pi).copied();
        let t_ch = txt.get(ti).copied();
        // `*` must be tested before the literal branch: a literal `*` in the name would
        // otherwise consume the wildcard as a plain character.
        if p_ch == Some('*') {
            star_pi = Some(pi);
            match_ti = ti;
            pi += 1;
        } else if p_ch == Some('?') || (p_ch.is_some() && p_ch == t_ch) {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            match_ti += 1;
            ti = match_ti;
        } else {
            return false;
        }
    }

    while pat.get(pi).copied() == Some('*') {
        pi += 1;
    }

    pi == pat.len()
}

#[derive(Clone, Copy, Debug)]
enum NaturalChunk<'a> {
    Digits(&'a str),
    Char(char),
}

fn next_natural_chunk(s: &str) -> Option<(NaturalChunk<'_>, &str)> {
    let first = s.chars().next()?;
    if first.is_ascii_digit() {
        let digit_bytes = s
            .as_bytes()
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        let (head, tail) = s.split_at(digit_bytes);
        Some((NaturalChunk::Digits(head), tail))
    } else {
        let len = first.len_utf8();
        let (_, tail) = s.split_at(len);
        Some((NaturalChunk::Char(first), tail))
    }
}

fn compare_digit_runs(a: &str, b: &str) -> Ordering {
    let a_trimmed = a.trim_start_matches('0');
    let b_trimmed = b.trim_start_matches('0');
    a_trimmed
        .len()
        .cmp(&b_trimmed.len())
        .then_with(|| a_trimmed.cmp(b_trimmed))
}

/// Natural case-insensitive total ordering comparing embedded ASCII digit runs numerically.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ra = a;
    let mut rb = b;

    loop {
        match (next_natural_chunk(ra), next_natural_chunk(rb)) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some((ca, tail_a)), Some((cb, tail_b))) => {
                let ord = match (ca, cb) {
                    (NaturalChunk::Digits(da), NaturalChunk::Digits(db)) => {
                        compare_digit_runs(da, db)
                    }
                    (NaturalChunk::Char(xa), NaturalChunk::Char(xb)) => {
                        xa.to_lowercase().cmp(xb.to_lowercase())
                    }
                    (NaturalChunk::Digits(_), NaturalChunk::Char(xb)) => {
                        let first_lower = xb.to_lowercase().next().unwrap_or(xb);
                        if first_lower < '0' {
                            Ordering::Greater
                        } else {
                            Ordering::Less
                        }
                    }
                    (NaturalChunk::Char(xa), NaturalChunk::Digits(_)) => {
                        let first_lower = xa.to_lowercase().next().unwrap_or(xa);
                        if first_lower < '0' {
                            Ordering::Less
                        } else {
                            Ordering::Greater
                        }
                    }
                };
                if ord != Ordering::Equal {
                    return ord;
                }
                ra = tail_a;
                rb = tail_b;
            }
        }
    }
}

fn validate_metadata_text(text: &str) -> Result<(), BlockError> {
    if text.len() > MAX_BLOCK_DESCRIPTION_BYTES {
        return Err(BlockError::CapacityExceeded);
    }
    if text.contains('\0') {
        return Err(BlockError::InvalidName);
    }
    Ok(())
}

fn validate_point3(point: [f64; 3]) -> Result<(), BlockError> {
    let [x, y, z] = point;
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return Err(BlockError::InvalidTransform);
    }
    Ok(())
}

fn truncate_utf8_prefix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.get(..end).unwrap_or("")
}

/// Deterministic in-memory table of block definitions, block instances, and non-instance objects.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockTable {
    definitions: BTreeMap<BlockDefinitionId, BlockDefinition>,
    name_index: BTreeMap<String, BlockDefinitionId>,
    instances: BTreeMap<ObjectId, BlockInstance>,
    non_instances: BTreeMap<ObjectId, NonInstanceObject>,
}

impl BlockTable {
    /// Creates an empty [`BlockTable`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a validated [`BlockDefinition`], enforcing unique IDs, case-insensitive unique
    /// names, valid member references, and acyclicity within [`MAX_NESTING_DEPTH`].
    pub fn add_definition(&mut self, mut def: BlockDefinition) -> Result<(), BlockError> {
        if self.definitions.len() >= MAX_BLOCK_DEFINITIONS {
            return Err(BlockError::CapacityExceeded);
        }
        if def.id == NIL_ID {
            return Err(BlockError::NilId);
        }
        if self.definitions.contains_key(&def.id) {
            return Err(BlockError::DuplicateId);
        }
        def.name = normalize_definition_name(&def.name)?;
        let folded = fold_definition_name(&def.name);
        if self.name_index.contains_key(&folded) {
            return Err(BlockError::DuplicateName);
        }

        validate_metadata_text(&def.description)?;
        validate_metadata_text(&def.url)?;
        validate_metadata_text(&def.url_description)?;
        if let Some(ref link_path) = def.link_path {
            validate_metadata_text(link_path)?;
        }
        validate_point3(def.base_point)?;

        self.validate_members_for_definition(def.id, &def.members)?;

        self.name_index.insert(folded, def.id);
        self.definitions.insert(def.id, def);
        Ok(())
    }

    /// Renames an existing definition, allowing case-only renames on the same definition while
    /// refusing case-insensitive collisions with other definitions.
    pub fn rename_definition(
        &mut self,
        id: BlockDefinitionId,
        new_name: &str,
    ) -> Result<String, BlockError> {
        if id == NIL_ID {
            return Err(BlockError::NilId);
        }
        let existing_name = self
            .definitions
            .get(&id)
            .ok_or(BlockError::DefinitionNotFound)?
            .name
            .clone();
        let normalized = normalize_definition_name(new_name)?;
        let new_folded = fold_definition_name(&normalized);
        let old_folded = fold_definition_name(&existing_name);

        if new_folded != old_folded && self.name_index.contains_key(&new_folded) {
            return Err(BlockError::DuplicateName);
        }

        if new_folded != old_folded {
            self.name_index.remove(&old_folded);
            self.name_index.insert(new_folded, id);
        }
        if let Some(def) = self.definitions.get_mut(&id) {
            def.name = normalized.clone();
        }
        Ok(normalized)
    }

    /// Updates non-structural metadata fields on an existing block definition.
    #[allow(clippy::too_many_arguments)]
    pub fn update_definition_metadata(
        &mut self,
        id: BlockDefinitionId,
        description: String,
        url: String,
        url_description: String,
        base_point: [f64; 3],
        link_mode: BlockLinkMode,
        link_path: Option<String>,
    ) -> Result<(), BlockError> {
        if id == NIL_ID {
            return Err(BlockError::NilId);
        }
        validate_metadata_text(&description)?;
        validate_metadata_text(&url)?;
        validate_metadata_text(&url_description)?;
        if let Some(ref path) = link_path {
            validate_metadata_text(path)?;
        }
        validate_point3(base_point)?;

        let def = self
            .definitions
            .get_mut(&id)
            .ok_or(BlockError::DefinitionNotFound)?;
        def.description = description;
        def.url = url;
        def.url_description = url_description;
        def.base_point = base_point;
        def.link_mode = link_mode;
        def.link_path = link_path;
        Ok(())
    }

    /// Replaces the member list of an existing block definition after validating all members,
    /// acyclicity, and [`MAX_NESTING_DEPTH`].
    pub fn set_definition_members(
        &mut self,
        id: BlockDefinitionId,
        members: Vec<BlockMember>,
    ) -> Result<(), BlockError> {
        if id == NIL_ID {
            return Err(BlockError::NilId);
        }
        if !self.definitions.contains_key(&id) {
            return Err(BlockError::DefinitionNotFound);
        }
        self.validate_members_for_definition(id, &members)?;
        if let Some(def) = self.definitions.get_mut(&id) {
            def.members = members;
        }
        Ok(())
    }

    /// Removes an unused block definition, refusing if any top-level or nested instance still references it.
    pub fn remove_definition(
        &mut self,
        id: BlockDefinitionId,
    ) -> Result<BlockDefinition, BlockError> {
        if id == NIL_ID {
            return Err(BlockError::NilId);
        }
        if !self.definitions.contains_key(&id) {
            return Err(BlockError::DefinitionNotFound);
        }
        if self.total_use_count(id) > 0 {
            return Err(BlockError::DefinitionInUse);
        }
        let def = self
            .definitions
            .remove(&id)
            .ok_or(BlockError::DefinitionNotFound)?;
        let folded = fold_definition_name(&def.name);
        self.name_index.remove(&folded);
        Ok(def)
    }

    /// Looks up a block definition by ID.
    pub fn definition(&self, id: BlockDefinitionId) -> Option<&BlockDefinition> {
        self.definitions.get(&id)
    }

    /// Looks up a block definition by case-insensitive trimmed name.
    pub fn definition_by_name(&self, name: &str) -> Option<&BlockDefinition> {
        let folded = fold_definition_name(name);
        if folded.is_empty() {
            return None;
        }
        self.name_index
            .get(&folded)
            .and_then(|id| self.definitions.get(id))
    }

    /// Iterates over all block definitions in deterministic ID order.
    pub fn definitions(&self) -> impl Iterator<Item = &BlockDefinition> {
        self.definitions.values()
    }

    /// Returns the number of stored block definitions.
    pub fn definition_count(&self) -> usize {
        self.definitions.len()
    }

    /// Adds a top-level [`BlockInstance`] after validating IDs, capacity, definition existence, and transform.
    pub fn add_instance(&mut self, instance: BlockInstance) -> Result<(), BlockError> {
        if instance.id == NIL_ID || instance.definition_id == NIL_ID || instance.layer_id == NIL_ID
        {
            return Err(BlockError::NilId);
        }
        if instance.group_ids.len() > MAX_BLOCK_MEMBERS {
            return Err(BlockError::CapacityExceeded);
        }
        if instance.group_ids.contains(&NIL_ID) {
            return Err(BlockError::NilId);
        }
        instance.transform.validate()?;
        if self.object_count() >= MAX_BLOCK_OBJECTS {
            return Err(BlockError::CapacityExceeded);
        }
        if self.instances.contains_key(&instance.id)
            || self.non_instances.contains_key(&instance.id)
        {
            return Err(BlockError::DuplicateId);
        }
        if !self.definitions.contains_key(&instance.definition_id) {
            return Err(BlockError::DefinitionNotFound);
        }
        self.instances.insert(instance.id, instance);
        Ok(())
    }

    /// Removes a top-level [`BlockInstance`] by ID.
    pub fn remove_instance(&mut self, id: ObjectId) -> Result<BlockInstance, BlockError> {
        if id == NIL_ID {
            return Err(BlockError::NilId);
        }
        self.instances
            .remove(&id)
            .ok_or(BlockError::InstanceNotFound)
    }

    /// Replaces the affine transform of an existing [`BlockInstance`].
    pub fn set_instance_transform(
        &mut self,
        id: ObjectId,
        transform: AffineTransform4x4,
    ) -> Result<(), BlockError> {
        if id == NIL_ID {
            return Err(BlockError::NilId);
        }
        transform.validate()?;
        let inst = self
            .instances
            .get_mut(&id)
            .ok_or(BlockError::InstanceNotFound)?;
        inst.transform = transform;
        Ok(())
    }

    /// Reassigns an existing [`BlockInstance`] to `new_def_id`, verifying the target definition exists and is acyclic.
    pub fn set_instance_definition(
        &mut self,
        id: ObjectId,
        new_def_id: BlockDefinitionId,
    ) -> Result<(), BlockError> {
        if id == NIL_ID || new_def_id == NIL_ID {
            return Err(BlockError::NilId);
        }
        if !self.definitions.contains_key(&new_def_id) {
            return Err(BlockError::DefinitionNotFound);
        }
        self.verify_definition_acyclic(new_def_id)?;
        let inst = self
            .instances
            .get_mut(&id)
            .ok_or(BlockError::InstanceNotFound)?;
        inst.definition_id = new_def_id;
        Ok(())
    }

    /// Updates the [`ObjectState`] of an existing [`BlockInstance`].
    pub fn set_instance_state(
        &mut self,
        id: ObjectId,
        state: ObjectState,
    ) -> Result<(), BlockError> {
        if id == NIL_ID {
            return Err(BlockError::NilId);
        }
        let inst = self
            .instances
            .get_mut(&id)
            .ok_or(BlockError::InstanceNotFound)?;
        inst.state = state;
        Ok(())
    }

    /// Registers a top-level [`NonInstanceObject`] in the document object table.
    pub fn add_non_instance(&mut self, obj: NonInstanceObject) -> Result<(), BlockError> {
        if obj.id == NIL_ID || obj.layer_id == NIL_ID {
            return Err(BlockError::NilId);
        }
        if self.object_count() >= MAX_BLOCK_OBJECTS {
            return Err(BlockError::CapacityExceeded);
        }
        if self.instances.contains_key(&obj.id) || self.non_instances.contains_key(&obj.id) {
            return Err(BlockError::DuplicateId);
        }
        self.non_instances.insert(obj.id, obj);
        Ok(())
    }

    /// Removes a top-level [`NonInstanceObject`] by ID.
    pub fn remove_non_instance(&mut self, id: ObjectId) -> Result<NonInstanceObject, BlockError> {
        if id == NIL_ID {
            return Err(BlockError::NilId);
        }
        self.non_instances
            .remove(&id)
            .ok_or(BlockError::InstanceNotFound)
    }

    /// Looks up a top-level [`BlockInstance`] by ID.
    pub fn instance(&self, id: ObjectId) -> Option<&BlockInstance> {
        self.instances.get(&id)
    }

    /// Iterates over all top-level [`BlockInstance`]s in deterministic ID order.
    pub fn instances(&self) -> impl Iterator<Item = &BlockInstance> {
        self.instances.values()
    }

    /// Returns the number of top-level block instances.
    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }

    /// Looks up a top-level [`NonInstanceObject`] by ID.
    pub fn non_instance(&self, id: ObjectId) -> Option<&NonInstanceObject> {
        self.non_instances.get(&id)
    }

    /// Returns `true` when `id` belongs to a registered [`NonInstanceObject`].
    pub fn is_non_instance(&self, id: ObjectId) -> bool {
        self.non_instances.contains_key(&id)
    }

    /// Returns the total number of top-level objects (block instances plus non-instances).
    pub fn object_count(&self) -> usize {
        self.instances.len() + self.non_instances.len()
    }

    /// Returns all selectable (`Normal`) block instances in deterministic ID order.
    pub fn selectable_instances(&self) -> Vec<&BlockInstance> {
        self.instances
            .values()
            .filter(|inst| inst.state.is_selectable())
            .collect()
    }

    /// Returns the IDs of all selectable (`Normal`) block instances in deterministic ID order.
    pub fn selectable_instance_ids(&self) -> Vec<ObjectId> {
        self.instances
            .values()
            .filter(|inst| inst.state.is_selectable())
            .map(|inst| inst.id)
            .collect()
    }

    /// Returns all selectable (`Normal`) block instances on `layer_id` in deterministic ID order.
    pub fn selectable_instances_on_layer(&self, layer_id: LayerId) -> Vec<&BlockInstance> {
        self.instances
            .values()
            .filter(|inst| inst.state.is_selectable() && inst.layer_id == layer_id)
            .collect()
    }

    /// Returns all top-level block instances referencing `def_id`.
    pub fn instances_for_definition(&self, def_id: BlockDefinitionId) -> Vec<&BlockInstance> {
        self.instances
            .values()
            .filter(|inst| inst.definition_id == def_id)
            .collect()
    }

    /// Returns all selectable (`Normal`) top-level block instances referencing `def_id`.
    pub fn selectable_instances_for_definition(
        &self,
        def_id: BlockDefinitionId,
    ) -> Vec<&BlockInstance> {
        self.instances
            .values()
            .filter(|inst| inst.state.is_selectable() && inst.definition_id == def_id)
            .collect()
    }

    /// Counts top-level block instances referencing `def_id`.
    pub fn top_level_use_count(&self, def_id: BlockDefinitionId) -> usize {
        self.instances
            .values()
            .filter(|inst| inst.definition_id == def_id)
            .count()
    }

    /// Counts nested instance member occurrences across all definitions referencing `def_id`.
    pub fn nested_use_count(&self, def_id: BlockDefinitionId) -> usize {
        self.definitions
            .values()
            .flat_map(|def| def.members.iter())
            .filter(|member| {
                matches!(
                    member.kind,
                    BlockMemberKind::NestedInstance { definition_id, .. } if definition_id == def_id
                )
            })
            .count()
    }

    /// Returns `top_level_use_count(def_id) + nested_use_count(def_id)`.
    pub fn total_use_count(&self, def_id: BlockDefinitionId) -> usize {
        self.top_level_use_count(def_id) + self.nested_use_count(def_id)
    }

    /// Returns selectable block instances whose definition name matches any non-empty pattern
    /// in `patterns` (case-insensitive, supporting `*` and `?` wildcards).
    pub fn select_instances_by_names(&self, patterns: &[&str]) -> Vec<&BlockInstance> {
        let trimmed: Vec<&str> = patterns
            .iter()
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .collect();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let matching_defs: BTreeSet<BlockDefinitionId> = self
            .definitions
            .values()
            .filter(|def| {
                trimmed
                    .iter()
                    .any(|pat| wildcard_match_case_insensitive(pat, &def.name))
            })
            .map(|def| def.id)
            .collect();
        if matching_defs.is_empty() {
            return Vec::new();
        }
        self.instances
            .values()
            .filter(|inst| {
                inst.state.is_selectable() && matching_defs.contains(&inst.definition_id)
            })
            .collect()
    }

    /// Returns all top-level block instances whose transform has negative 3x3 determinant (`det3x3 < 0.0`).
    pub fn mirrored_instances(&self) -> Vec<&BlockInstance> {
        self.instances
            .values()
            .filter(|inst| inst.transform.is_mirrored())
            .collect()
    }

    /// Returns all selectable (`Normal`) top-level block instances whose transform has negative
    /// 3x3 determinant (`det3x3 < 0.0`).
    pub fn selectable_mirrored_instances(&self) -> Vec<&BlockInstance> {
        self.instances
            .values()
            .filter(|inst| inst.state.is_selectable() && inst.transform.is_mirrored())
            .collect()
    }

    /// Returns `true` if adding a nested reference `parent_def_id -> child_def_id` would create a cycle.
    ///
    /// Uses a bounded iterative DFS up to [`MAX_NESTING_DEPTH`].
    pub fn would_create_cycle(
        &self,
        parent_def_id: BlockDefinitionId,
        child_def_id: BlockDefinitionId,
    ) -> Result<bool, BlockError> {
        if parent_def_id == NIL_ID || child_def_id == NIL_ID {
            return Err(BlockError::NilId);
        }
        if parent_def_id == child_def_id {
            return Ok(true);
        }

        let mut visited = BTreeSet::new();
        let mut stack = Vec::new();
        visited.insert(child_def_id);
        stack.push((child_def_id, 0usize));

        while let Some((current_id, depth)) = stack.pop() {
            let Some(def) = self.definitions.get(&current_id) else {
                continue;
            };
            for member in &def.members {
                if let BlockMemberKind::NestedInstance { definition_id, .. } = member.kind {
                    if definition_id == parent_def_id {
                        return Ok(true);
                    }
                    let next_depth = depth + 1;
                    if next_depth > MAX_NESTING_DEPTH {
                        return Err(BlockError::NestingDepthExceeded);
                    }
                    if visited.insert(definition_id) {
                        stack.push((definition_id, next_depth));
                    }
                }
            }
        }

        Ok(false)
    }

    /// Returns sorted, deduplicated IDs of definitions that directly nest `def_id`.
    pub fn nested_parent_definitions(&self, def_id: BlockDefinitionId) -> Vec<BlockDefinitionId> {
        self.definitions
            .values()
            .filter(|def| {
                def.members.iter().any(|member| {
                    matches!(
                        member.kind,
                        BlockMemberKind::NestedInstance { definition_id, .. } if definition_id == def_id
                    )
                })
            })
            .map(|def| def.id)
            .collect()
    }

    /// Returns sorted, deduplicated IDs of definitions directly nested inside `def_id`.
    pub fn nested_child_definitions(&self, def_id: BlockDefinitionId) -> Vec<BlockDefinitionId> {
        let Some(def) = self.definitions.get(&def_id) else {
            return Vec::new();
        };
        let ids: BTreeSet<BlockDefinitionId> = def
            .members
            .iter()
            .filter_map(|member| match member.kind {
                BlockMemberKind::NestedInstance { definition_id, .. } => Some(definition_id),
                BlockMemberKind::Geometry { .. } => None,
            })
            .collect();
        ids.into_iter().collect()
    }

    /// Computes a deterministic unused definition name derived from `base_name` (case-insensitively
    /// unique against existing definitions and within [`MAX_BLOCK_NAME_BYTES`]).
    pub fn next_unique_definition_name(&self, base_name: &str) -> Result<String, BlockError> {
        let normalized = normalize_definition_name(base_name)?;
        let folded = fold_definition_name(&normalized);
        if !self.name_index.contains_key(&folded) {
            return Ok(normalized);
        }

        let max_attempts = self.definitions.len().saturating_add(2);
        for index in 1..=max_attempts {
            let suffix = format!("_{index}");
            let max_prefix = MAX_BLOCK_NAME_BYTES.saturating_sub(suffix.len());
            let prefix = truncate_utf8_prefix(&normalized, max_prefix).trim_end();
            let candidate = if prefix.is_empty() {
                format!("block_{index}")
            } else {
                format!("{prefix}{suffix}")
            };
            let candidate_norm = normalize_definition_name(&candidate)?;
            let candidate_folded = fold_definition_name(&candidate_norm);
            if !self.name_index.contains_key(&candidate_folded) {
                return Ok(candidate_norm);
            }
        }

        Err(BlockError::CapacityExceeded)
    }

    /// Clones `source_def_id` under a fresh [`BlockDefinitionId`] and unique name (preferring
    /// `preferred_name` when supplied), returning the new definition's ID.
    pub fn clone_definition_unique(
        &mut self,
        source_def_id: BlockDefinitionId,
        preferred_name: Option<&str>,
    ) -> Result<BlockDefinitionId, BlockError> {
        if source_def_id == NIL_ID {
            return Err(BlockError::NilId);
        }
        if self.definitions.len() >= MAX_BLOCK_DEFINITIONS {
            return Err(BlockError::CapacityExceeded);
        }
        let source = self
            .definitions
            .get(&source_def_id)
            .ok_or(BlockError::DefinitionNotFound)?
            .clone();

        let base = preferred_name.unwrap_or(&source.name);
        let unique_name = self.next_unique_definition_name(base)?;
        let new_id = self.allocate_definition_id()?;

        let cloned = BlockDefinition {
            id: new_id,
            name: unique_name,
            description: source.description,
            url: source.url,
            url_description: source.url_description,
            base_point: source.base_point,
            link_mode: source.link_mode,
            link_path: source.link_path,
            members: source.members,
        };
        self.add_definition(cloned)?;
        Ok(new_id)
    }

    /// Resets the scale of `instance_id` according to `mode`, returning `Ok(true)` if modified.
    pub fn reset_instance_scale(
        &mut self,
        instance_id: ObjectId,
        mode: ResetScaleMode,
    ) -> Result<bool, BlockError> {
        if instance_id == NIL_ID {
            return Err(BlockError::NilId);
        }
        let inst = self
            .instances
            .get_mut(&instance_id)
            .ok_or(BlockError::InstanceNotFound)?;
        let updated = inst.transform.reset_scale(mode)?;
        let changed = !inst.transform.bit_eq(&updated);
        if changed {
            inst.transform = updated;
        }
        Ok(changed)
    }

    fn allocate_definition_id(&self) -> Result<BlockDefinitionId, BlockError> {
        if let Some(last_id) = self.definitions.keys().next_back() {
            if let Some(next_id) = last_id.checked_add(1) {
                return Ok(next_id);
            }
        } else {
            return Ok(1);
        }
        for candidate in 1..=u64::MAX {
            if !self.definitions.contains_key(&candidate) {
                return Ok(candidate);
            }
        }
        Err(BlockError::CapacityExceeded)
    }

    fn validate_members_for_definition(
        &self,
        def_id: BlockDefinitionId,
        members: &[BlockMember],
    ) -> Result<(), BlockError> {
        if members.len() > MAX_BLOCK_MEMBERS {
            return Err(BlockError::CapacityExceeded);
        }
        let mut seen_member_ids = BTreeSet::new();
        let mut max_child_depth = 0usize;
        let mut has_nested = false;

        for member in members {
            if member.id == NIL_ID || member.layer_id == NIL_ID {
                return Err(BlockError::NilId);
            }
            if !seen_member_ids.insert(member.id) {
                return Err(BlockError::DuplicateId);
            }
            match member.kind {
                BlockMemberKind::Geometry { object_id, .. } => {
                    if object_id == NIL_ID {
                        return Err(BlockError::NilId);
                    }
                }
                BlockMemberKind::NestedInstance {
                    instance_id,
                    definition_id,
                    transform,
                } => {
                    if instance_id == NIL_ID || definition_id == NIL_ID {
                        return Err(BlockError::NilId);
                    }
                    transform.validate()?;
                    if definition_id == def_id {
                        return Err(BlockError::CycleDetected);
                    }
                    if !self.definitions.contains_key(&definition_id) {
                        return Err(BlockError::DefinitionNotFound);
                    }
                    if self.would_create_cycle(def_id, definition_id)? {
                        return Err(BlockError::CycleDetected);
                    }
                    let child_depth = self.subtree_depth(definition_id)?;
                    has_nested = true;
                    if child_depth > max_child_depth {
                        max_child_depth = child_depth;
                    }
                }
            }
        }

        if has_nested {
            let ancestor_depth = self.max_ancestor_depth(def_id)?;
            let total_depth = ancestor_depth
                .saturating_add(1)
                .saturating_add(max_child_depth);
            if total_depth > MAX_NESTING_DEPTH {
                return Err(BlockError::NestingDepthExceeded);
            }
        }

        Ok(())
    }

    fn verify_definition_acyclic(&self, root_id: BlockDefinitionId) -> Result<(), BlockError> {
        let _ = self.subtree_depth(root_id)?;
        Ok(())
    }

    fn subtree_depth(&self, root_id: BlockDefinitionId) -> Result<usize, BlockError> {
        let mut memo = BTreeMap::new();
        let mut on_stack = BTreeSet::new();
        self.subtree_depth_inner(root_id, 0, &mut memo, &mut on_stack)
    }

    fn subtree_depth_inner(
        &self,
        node_id: BlockDefinitionId,
        current_depth: usize,
        memo: &mut BTreeMap<BlockDefinitionId, usize>,
        on_stack: &mut BTreeSet<BlockDefinitionId>,
    ) -> Result<usize, BlockError> {
        if current_depth > MAX_NESTING_DEPTH {
            return Err(BlockError::NestingDepthExceeded);
        }
        if let Some(&cached) = memo.get(&node_id) {
            if current_depth.saturating_add(cached) > MAX_NESTING_DEPTH {
                return Err(BlockError::NestingDepthExceeded);
            }
            return Ok(cached);
        }
        if !on_stack.insert(node_id) {
            return Err(BlockError::CycleDetected);
        }

        let mut max_child = 0usize;
        if let Some(def) = self.definitions.get(&node_id) {
            for member in &def.members {
                if let BlockMemberKind::NestedInstance { definition_id, .. } = member.kind {
                    let child_depth =
                        self.subtree_depth_inner(definition_id, current_depth + 1, memo, on_stack)?;
                    let edge_depth = child_depth.saturating_add(1);
                    if edge_depth > max_child {
                        max_child = edge_depth;
                    }
                }
            }
        }

        on_stack.remove(&node_id);
        memo.insert(node_id, max_child);
        Ok(max_child)
    }

    fn max_ancestor_depth(&self, target_id: BlockDefinitionId) -> Result<usize, BlockError> {
        let mut memo = BTreeMap::new();
        let mut on_stack = BTreeSet::new();
        self.max_ancestor_depth_inner(target_id, 0, &mut memo, &mut on_stack)
    }

    fn max_ancestor_depth_inner(
        &self,
        node_id: BlockDefinitionId,
        current_depth: usize,
        memo: &mut BTreeMap<BlockDefinitionId, usize>,
        on_stack: &mut BTreeSet<BlockDefinitionId>,
    ) -> Result<usize, BlockError> {
        if current_depth > MAX_NESTING_DEPTH {
            return Err(BlockError::NestingDepthExceeded);
        }
        if let Some(&cached) = memo.get(&node_id) {
            return Ok(cached);
        }
        if !on_stack.insert(node_id) {
            return Err(BlockError::CycleDetected);
        }

        let mut max_parent = 0usize;
        for parent_id in self.nested_parent_definitions(node_id) {
            let parent_depth =
                self.max_ancestor_depth_inner(parent_id, current_depth + 1, memo, on_stack)?;
            let candidate = parent_depth.saturating_add(1);
            if candidate > max_parent {
                max_parent = candidate;
            }
        }

        on_stack.remove(&node_id);
        memo.insert(node_id, max_parent);
        Ok(max_parent)
    }
}
