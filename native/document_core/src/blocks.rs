// SPDX-License-Identifier: GPL-3.0-or-later

//! Deterministic block definition/instance table and `T * R * S` scale-reset
//! engine for `BlockResetScale` (#988).
//!
//! Uses only ordered `BTreeMap` / `BTreeSet` collections so iteration and
//! cross-platform builds remain deterministic with no randomly seeded hashing.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Tolerance used to compare axis scales and verify preserved rotation/translation.
pub const SCALE_MATCH_TOLERANCE: f64 = 1e-12;

/// Maximum off-diagonal unit-column dot product accepted as orthogonal `R * S`.
pub const ORTHOGONALITY_TOLERANCE: f64 = 1e-12;

/// Minimum allowed column scale or unit-basis determinant magnitude.
pub const SINGULAR_TOLERANCE: f64 = 1e-12;

/// Maximum number of definitions, instances, or selection IDs per table/batch.
pub const MAX_BLOCK_RECORDS: usize = 65_536;

/// Maximum UTF-8 byte length for a block definition name.
pub const MAX_DEFINITION_NAME_BYTES: usize = 16_384;

/// Stable 16-byte object identifier (must be non-nil).
pub type ObjectId = [u8; 16];

/// Stable 16-byte block definition identifier (must be non-nil).
pub type BlockDefinitionId = [u8; 16];

/// Three-dimensional point or vector `[x, y, z]`.
pub type Point3 = [f64; 3];

/// Row-major 3x3 linear transform matrix.
pub type Matrix3 = [[f64; 3]; 3];

/// Row-major 4x4 affine transform matrix transforming column vectors `p' = M * p`.
pub type Matrix4 = [[f64; 4]; 4];

const NIL_ID: [u8; 16] = [0u8; 16];

/// Scale-reset target mode for `BlockResetScale`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ResetScaleMode {
    /// Reset scale to uniform `(1.0, 1.0, 1.0)`.
    One,
    /// If two axes match within tolerance, match the third to them; otherwise
    /// set all three axes to the arithmetic mean `(sx + sy + sz) / 3.0`.
    #[default]
    Auto,
}

/// Structured error returned by block table and `T * R * S` operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockError {
    InvalidIdentity(&'static str),
    InvalidDefinitionName(&'static str),
    MissingDefinition(BlockDefinitionId),
    MissingInstance(ObjectId),
    DuplicateIdentity(&'static str),
    NonFiniteMatrix,
    NonFiniteVector,
    InvalidAffineBottomRow,
    SingularTransform,
    LimitExceeded(&'static str),
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIdentity(msg) => write!(f, "invalid block identity: {msg}"),
            Self::InvalidDefinitionName(msg) => write!(f, "invalid block definition name: {msg}"),
            Self::MissingDefinition(_) => write!(f, "block definition does not exist"),
            Self::MissingInstance(_) => write!(f, "block instance does not exist"),
            Self::DuplicateIdentity(msg) => write!(f, "duplicate block identity: {msg}"),
            Self::NonFiniteMatrix => write!(f, "transform matrix contains NaN or infinite entry"),
            Self::NonFiniteVector => write!(f, "vector or scale contains NaN or infinite entry"),
            Self::InvalidAffineBottomRow => {
                write!(f, "affine matrix bottom row must be exactly [0, 0, 0, 1]")
            }
            Self::SingularTransform => {
                write!(f, "transform has zero-scale or linearly dependent axes")
            }
            Self::LimitExceeded(msg) => write!(f, "block table limit exceeded: {msg}"),
        }
    }
}

impl std::error::Error for BlockError {}

/// Exact `T * R * S` decomposition of a 4x4 affine transform.
///
/// For orthogonal-axis `T * R * S` transforms, `rotation` and `scale` are exact
/// and recomposing `T * R * S` recovers the original transform. For sheared
/// inputs, `rotation` is the nearest orthogonal polar factor and `scale` holds the
/// diagonal of `Q^T * M`, discarding off-diagonal shear so recomposition does not
/// round-trip the original shear. `det_sign` preserves reflection orientation when
/// `det_sign < 0.0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrsDecomposition {
    pub translation: Point3,
    pub rotation: Matrix3,
    pub scale: [f64; 3],
    pub det_sign: f64,
}

/// Result of resetting scale on one 4x4 affine transform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResetTransformResult {
    pub original_scale: [f64; 3],
    pub new_scale: [f64; 3],
    pub matrix: Matrix4,
    pub changed: bool,
}

/// Immutable block definition entry; its `member_object_ids` represent the
/// definition's master objects, which `BlockResetScale` never modifies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockDefinition {
    pub id: BlockDefinitionId,
    pub name: String,
    pub member_object_ids: Vec<ObjectId>,
}

/// Block instance entry referencing a [`BlockDefinition`] with a 4x4 affine transform.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockInstance {
    pub id: ObjectId,
    pub definition_id: BlockDefinitionId,
    pub transform: Matrix4,
}

/// Per-instance scale-reset record emitted by [`BlockTable::reset_selection_scales`].
#[derive(Clone, Debug, PartialEq)]
pub struct InstanceResetRecord {
    pub instance_id: ObjectId,
    pub definition_id: BlockDefinitionId,
    pub original_scale: [f64; 3],
    pub new_scale: [f64; 3],
    pub old_transform: Matrix4,
    pub new_transform: Matrix4,
    pub changed: bool,
}

/// Summary of applying `BlockResetScale` across a selection of document IDs.
#[derive(Clone, Debug, PartialEq)]
pub struct BatchResetOutcome {
    pub mode: ResetScaleMode,
    pub applied: Vec<InstanceResetRecord>,
    pub ignored_non_instance_count: usize,
    pub unchanged_instance_count: usize,
}

/// Deterministic ordered table of block definitions and block instances.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockTable {
    definitions: BTreeMap<BlockDefinitionId, BlockDefinition>,
    instances: BTreeMap<ObjectId, BlockInstance>,
}

impl BlockTable {
    /// Creates an empty block definition/instance table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a validated [`BlockDefinition`].
    pub fn insert_definition(&mut self, definition: BlockDefinition) -> Result<(), BlockError> {
        if definition.id == NIL_ID {
            return Err(BlockError::InvalidIdentity(
                "block definition id must be non-nil",
            ));
        }
        if definition.name.is_empty() {
            return Err(BlockError::InvalidDefinitionName(
                "block definition name must not be empty",
            ));
        }
        if definition.name.len() > MAX_DEFINITION_NAME_BYTES {
            return Err(BlockError::LimitExceeded(
                "block definition name exceeds byte limit",
            ));
        }
        if definition.member_object_ids.len() > MAX_BLOCK_RECORDS {
            return Err(BlockError::LimitExceeded(
                "block definition member count exceeds limit",
            ));
        }
        if self.definitions.len() >= MAX_BLOCK_RECORDS {
            return Err(BlockError::LimitExceeded(
                "block definition table capacity reached",
            ));
        }
        if self.definitions.contains_key(&definition.id) {
            return Err(BlockError::DuplicateIdentity(
                "duplicate block definition id",
            ));
        }
        let mut seen_members = BTreeSet::new();
        for &member_id in &definition.member_object_ids {
            if member_id == NIL_ID {
                return Err(BlockError::InvalidIdentity(
                    "definition member id must be non-nil",
                ));
            }
            if !seen_members.insert(member_id) {
                return Err(BlockError::DuplicateIdentity(
                    "duplicate member id in block definition",
                ));
            }
        }
        self.definitions.insert(definition.id, definition);
        Ok(())
    }

    /// Inserts a validated [`BlockInstance`] whose definition exists and whose
    /// transform is a valid, non-singular 4x4 affine matrix.
    pub fn insert_instance(&mut self, instance: BlockInstance) -> Result<(), BlockError> {
        if instance.id == NIL_ID {
            return Err(BlockError::InvalidIdentity(
                "block instance id must be non-nil",
            ));
        }
        if instance.definition_id == NIL_ID {
            return Err(BlockError::InvalidIdentity(
                "instance definition_id must be non-nil",
            ));
        }
        if self.instances.len() >= MAX_BLOCK_RECORDS {
            return Err(BlockError::LimitExceeded(
                "block instance table capacity reached",
            ));
        }
        if self.instances.contains_key(&instance.id) {
            return Err(BlockError::DuplicateIdentity("duplicate block instance id"));
        }
        if !self.definitions.contains_key(&instance.definition_id) {
            return Err(BlockError::MissingDefinition(instance.definition_id));
        }
        let _ = decompose_trs(&instance.transform)?;
        self.instances.insert(instance.id, instance);
        Ok(())
    }

    /// Returns a block definition by ID.
    pub fn definition(&self, id: &BlockDefinitionId) -> Option<&BlockDefinition> {
        self.definitions.get(id)
    }

    /// Returns a block instance by ID.
    pub fn instance(&self, id: &ObjectId) -> Option<&BlockInstance> {
        self.instances.get(id)
    }

    /// Iterates over definitions in deterministic ID order.
    pub fn definitions(&self) -> impl Iterator<Item = (&BlockDefinitionId, &BlockDefinition)> {
        self.definitions.iter()
    }

    /// Iterates over instances in deterministic ID order.
    pub fn instances(&self) -> impl Iterator<Item = (&ObjectId, &BlockInstance)> {
        self.instances.iter()
    }

    /// Resets the scale of a single block instance in place while keeping its
    /// rotation, insertion point, and definition intact.
    pub fn reset_instance_scale(
        &mut self,
        instance_id: &ObjectId,
        mode: ResetScaleMode,
    ) -> Result<InstanceResetRecord, BlockError> {
        if *instance_id == NIL_ID {
            return Err(BlockError::InvalidIdentity(
                "block instance id must be non-nil",
            ));
        }
        let (definition_id, old_transform) = {
            let instance = self
                .instances
                .get(instance_id)
                .ok_or(BlockError::MissingInstance(*instance_id))?;
            (instance.definition_id, instance.transform)
        };
        let result = reset_transform_scale(&old_transform, mode)?;
        let (reported_scale, reported_transform) = if result.changed {
            if let Some(instance) = self.instances.get_mut(instance_id) {
                instance.transform = result.matrix;
            }
            (result.new_scale, result.matrix)
        } else {
            (result.original_scale, old_transform)
        };
        Ok(InstanceResetRecord {
            instance_id: *instance_id,
            definition_id,
            original_scale: result.original_scale,
            new_scale: reported_scale,
            old_transform,
            new_transform: reported_transform,
            changed: result.changed,
        })
    }

    /// Atomically resets the scale of all selected block instances while
    /// ignoring and counting non-instance IDs. If any selected instance fails
    /// validation, no instance transforms are modified.
    pub fn reset_selection_scales(
        &mut self,
        selected_ids: &[ObjectId],
        mode: ResetScaleMode,
    ) -> Result<BatchResetOutcome, BlockError> {
        if selected_ids.len() > MAX_BLOCK_RECORDS {
            return Err(BlockError::LimitExceeded(
                "selected id count exceeds batch limit",
            ));
        }
        let mut seen = BTreeSet::new();
        let mut ignored_non_instance_count: usize = 0;
        let mut staged = Vec::new();

        for &id in selected_ids {
            if id == NIL_ID {
                return Err(BlockError::InvalidIdentity(
                    "selected object id must be non-nil",
                ));
            }
            if !seen.insert(id) {
                continue;
            }
            match self.instances.get(&id) {
                None => {
                    ignored_non_instance_count += 1;
                }
                Some(instance) => {
                    if !self.definitions.contains_key(&instance.definition_id) {
                        return Err(BlockError::MissingDefinition(instance.definition_id));
                    }
                    let result = reset_transform_scale(&instance.transform, mode)?;
                    let (reported_scale, reported_transform) = if result.changed {
                        (result.new_scale, result.matrix)
                    } else {
                        (result.original_scale, instance.transform)
                    };
                    staged.push(InstanceResetRecord {
                        instance_id: id,
                        definition_id: instance.definition_id,
                        original_scale: result.original_scale,
                        new_scale: reported_scale,
                        old_transform: instance.transform,
                        new_transform: reported_transform,
                        changed: result.changed,
                    });
                }
            }
        }

        let mut unchanged_instance_count: usize = 0;
        for record in &staged {
            if record.changed {
                if let Some(instance) = self.instances.get_mut(&record.instance_id) {
                    instance.transform = record.new_transform;
                }
            } else {
                unchanged_instance_count += 1;
            }
        }

        Ok(BatchResetOutcome {
            mode,
            applied: staged,
            ignored_non_instance_count,
            unchanged_instance_count,
        })
    }
}

/// Validates that `matrix` contains only finite numbers and has an exact
/// `[0.0, 0.0, 0.0, 1.0]` homogeneous bottom row.
pub fn validate_affine_matrix(matrix: &Matrix4) -> Result<(), BlockError> {
    for row in matrix {
        for &value in row {
            if !value.is_finite() {
                return Err(BlockError::NonFiniteMatrix);
            }
        }
    }
    let [_, _, _, [b0, b1, b2, b3]] = *matrix;
    if b0 != 0.0 || b1 != 0.0 || b2 != 0.0 || b3 != 1.0 {
        return Err(BlockError::InvalidAffineBottomRow);
    }
    Ok(())
}

/// Decomposes a 4x4 affine transform `M = T * R * S`.
///
/// Uses exact column-norm extraction for orthogonal-axis `R * S` and
/// shear-discarding polar decomposition for invertible sheared transforms, while
/// cleanly rejecting non-finite, non-affine, zero-scale, or singular matrices.
/// Note that sheared inputs discard off-diagonal shear and therefore do not
/// round-trip through [`compose_trs`].
pub fn decompose_trs(matrix: &Matrix4) -> Result<TrsDecomposition, BlockError> {
    validate_affine_matrix(matrix)?;
    let [[m00, m01, m02, tx], [m10, m11, m12, ty], [m20, m21, m22, tz], _] = *matrix;
    let translation = [tx, ty, tz];

    let c0 = [m00, m10, m20];
    let c1 = [m01, m11, m21];
    let c2 = [m02, m12, m22];

    let s0 = norm3(c0);
    let s1 = norm3(c1);
    let s2 = norm3(c2);
    if !s0.is_finite()
        || !s1.is_finite()
        || !s2.is_finite()
        || s0 <= SINGULAR_TOLERANCE
        || s1 <= SINGULAR_TOLERANCE
        || s2 <= SINGULAR_TOLERANCE
    {
        return Err(BlockError::SingularTransform);
    }

    let u0 = scale3(c0, 1.0 / s0);
    let u1 = scale3(c1, 1.0 / s1);
    let u2 = scale3(c2, 1.0 / s2);

    let u_det = det3_cols(u0, u1, u2);
    if !u_det.is_finite() || u_det.abs() <= SINGULAR_TOLERANCE {
        return Err(BlockError::SingularTransform);
    }

    let max_dot = dot3(u0, u1)
        .abs()
        .max(dot3(u0, u2).abs())
        .max(dot3(u1, u2).abs());

    if max_dot <= ORTHOGONALITY_TOLERANCE {
        let rotation = cols_to_mat3(u0, u1, u2);
        let det_sign = if u_det < 0.0 { -1.0 } else { 1.0 };
        return Ok(TrsDecomposition {
            translation,
            rotation,
            scale: [s0, s1, s2],
            det_sign,
        });
    }

    let linear = [[m00, m01, m02], [m10, m11, m12], [m20, m21, m22]];
    let max_s = s0.max(s1).max(s2);
    let initial_scale = max_s * ((s0 / max_s) * (s1 / max_s) * (s2 / max_s)).cbrt();
    let rotation = polar_orthogonal_factor(&linear, initial_scale)?;
    let q_det = det3(&rotation);
    if !q_det.is_finite() || q_det.abs() <= SINGULAR_TOLERANCE {
        return Err(BlockError::SingularTransform);
    }
    let stretch = mat3_mul(&mat3_transpose(&rotation), &linear);
    let [[p00, _, _], [_, p11, _], [_, _, p22]] = stretch;
    if !p00.is_finite()
        || !p11.is_finite()
        || !p22.is_finite()
        || p00 <= SINGULAR_TOLERANCE
        || p11 <= SINGULAR_TOLERANCE
        || p22 <= SINGULAR_TOLERANCE
    {
        return Err(BlockError::SingularTransform);
    }
    let det_sign = if q_det < 0.0 { -1.0 } else { 1.0 };
    Ok(TrsDecomposition {
        translation,
        rotation,
        scale: [p00, p11, p22],
        det_sign,
    })
}

/// Computes the target uniform scale scalar according to `mode`.
pub fn compute_target_scale(scale: [f64; 3], mode: ResetScaleMode) -> f64 {
    let [sx, sy, sz] = scale;
    match mode {
        ResetScaleMode::One => 1.0,
        ResetScaleMode::Auto => {
            let ab = approx_equal_scale(sx, sy);
            let ac = approx_equal_scale(sx, sz);
            let bc = approx_equal_scale(sy, sz);
            if ab && ac && bc {
                (sx + sy + sz) / 3.0
            } else if ab {
                0.5 * (sx + sy)
            } else if ac {
                0.5 * (sx + sz)
            } else if bc {
                0.5 * (sy + sz)
            } else {
                (sx + sy + sz) / 3.0
            }
        }
    }
}

/// Recomposes `T * R * S` into a validated 4x4 affine matrix.
pub fn compose_trs(
    translation: Point3,
    rotation: &Matrix3,
    scale: [f64; 3],
) -> Result<Matrix4, BlockError> {
    if !translation.iter().all(|v| v.is_finite()) || !scale.iter().all(|v| v.is_finite()) {
        return Err(BlockError::NonFiniteVector);
    }
    for row in rotation {
        for &v in row {
            if !v.is_finite() {
                return Err(BlockError::NonFiniteMatrix);
            }
        }
    }
    let [sx, sy, sz] = scale;
    if sx.abs() <= SINGULAR_TOLERANCE
        || sy.abs() <= SINGULAR_TOLERANCE
        || sz.abs() <= SINGULAR_TOLERANCE
    {
        return Err(BlockError::SingularTransform);
    }
    let [[r00, r01, r02], [r10, r11, r12], [r20, r21, r22]] = *rotation;
    let c0 = [r00, r10, r20];
    let c1 = [r01, r11, r21];
    let c2 = [r02, r12, r22];
    let n0 = norm3(c0);
    let n1 = norm3(c1);
    let n2 = norm3(c2);
    if !n0.is_finite()
        || !n1.is_finite()
        || !n2.is_finite()
        || n0 <= SINGULAR_TOLERANCE
        || n1 <= SINGULAR_TOLERANCE
        || n2 <= SINGULAR_TOLERANCE
    {
        return Err(BlockError::SingularTransform);
    }
    let unit_det = det3_cols(
        scale3(c0, 1.0 / n0),
        scale3(c1, 1.0 / n1),
        scale3(c2, 1.0 / n2),
    );
    if !unit_det.is_finite() || unit_det.abs() <= SINGULAR_TOLERANCE {
        return Err(BlockError::SingularTransform);
    }
    let [tx, ty, tz] = translation;
    let matrix = [
        [r00 * sx, r01 * sy, r02 * sz, tx],
        [r10 * sx, r11 * sy, r12 * sz, ty],
        [r20 * sx, r21 * sy, r22 * sz, tz],
        [0.0, 0.0, 0.0, 1.0],
    ];
    validate_affine_matrix(&matrix)?;
    Ok(matrix)
}

/// Resets the non-uniform scale of `matrix` according to `mode`, keeping
/// `R` and `T` fixed within numerical precision.
pub fn reset_transform_scale(
    matrix: &Matrix4,
    mode: ResetScaleMode,
) -> Result<ResetTransformResult, BlockError> {
    let decomp = decompose_trs(matrix)?;
    let target = compute_target_scale(decomp.scale, mode);
    if !target.is_finite() || target <= SINGULAR_TOLERANCE {
        return Err(BlockError::SingularTransform);
    }
    let new_scale = [target, target, target];
    let recomposed = compose_trs(decomp.translation, &decomp.rotation, new_scale)?;
    let [ox, oy, oz] = decomp.scale;
    let changed = !approx_equal_scale(ox, target)
        || !approx_equal_scale(oy, target)
        || !approx_equal_scale(oz, target)
        || max_matrix_diff(matrix, &recomposed) > SCALE_MATCH_TOLERANCE * 1.0_f64.max(target.abs());
    Ok(ResetTransformResult {
        original_scale: decomp.scale,
        new_scale,
        matrix: recomposed,
        changed,
    })
}

fn approx_equal_scale(a: f64, b: f64) -> bool {
    (a - b).abs() <= SCALE_MATCH_TOLERANCE
}

fn max_matrix_diff(a: &Matrix4, b: &Matrix4) -> f64 {
    let mut max_diff = 0.0_f64;
    for (ra, rb) in a.iter().zip(b.iter()) {
        for (&va, &vb) in ra.iter().zip(rb.iter()) {
            let diff = (va - vb).abs();
            if diff > max_diff {
                max_diff = diff;
            }
        }
    }
    max_diff
}

fn dot3(a: Point3, b: Point3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm3(a: Point3) -> f64 {
    let max_abs = a[0].abs().max(a[1].abs()).max(a[2].abs());
    if max_abs == 0.0 || !max_abs.is_finite() {
        return max_abs;
    }
    let inv = 1.0 / max_abs;
    let [x, y, z] = [a[0] * inv, a[1] * inv, a[2] * inv];
    max_abs * (x * x + y * y + z * z).sqrt()
}

fn scale3(a: Point3, s: f64) -> Point3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn cols_to_mat3(c0: Point3, c1: Point3, c2: Point3) -> Matrix3 {
    [
        [c0[0], c1[0], c2[0]],
        [c0[1], c1[1], c2[1]],
        [c0[2], c1[2], c2[2]],
    ]
}

fn det3_cols(c0: Point3, c1: Point3, c2: Point3) -> f64 {
    c0[0] * (c1[1] * c2[2] - c1[2] * c2[1]) - c1[0] * (c0[1] * c2[2] - c0[2] * c2[1])
        + c2[0] * (c0[1] * c1[2] - c0[2] * c1[1])
}

fn det3(m: &Matrix3) -> f64 {
    let [[a00, a01, a02], [a10, a11, a12], [a20, a21, a22]] = *m;
    a00 * (a11 * a22 - a12 * a21) - a01 * (a10 * a22 - a12 * a20) + a02 * (a10 * a21 - a11 * a20)
}

fn mat3_transpose(m: &Matrix3) -> Matrix3 {
    let [[a00, a01, a02], [a10, a11, a12], [a20, a21, a22]] = *m;
    [[a00, a10, a20], [a01, a11, a21], [a02, a12, a22]]
}

fn mat3_mul(a: &Matrix3, b: &Matrix3) -> Matrix3 {
    let [[a00, a01, a02], [a10, a11, a12], [a20, a21, a22]] = *a;
    let [[b00, b01, b02], [b10, b11, b12], [b20, b21, b22]] = *b;
    [
        [
            a00 * b00 + a01 * b10 + a02 * b20,
            a00 * b01 + a01 * b11 + a02 * b21,
            a00 * b02 + a01 * b12 + a02 * b22,
        ],
        [
            a10 * b00 + a11 * b10 + a12 * b20,
            a10 * b01 + a11 * b11 + a12 * b21,
            a10 * b02 + a11 * b12 + a12 * b22,
        ],
        [
            a20 * b00 + a21 * b10 + a22 * b20,
            a20 * b01 + a21 * b11 + a22 * b21,
            a20 * b02 + a21 * b12 + a22 * b22,
        ],
    ]
}

fn frobenius_norm(m: &Matrix3) -> f64 {
    let mut max_abs = 0.0_f64;
    for row in m {
        for &v in row {
            let a = v.abs();
            if !a.is_finite() {
                return a;
            }
            if a > max_abs {
                max_abs = a;
            }
        }
    }
    if max_abs == 0.0 {
        return 0.0;
    }
    let inv = 1.0 / max_abs;
    let mut sum = 0.0_f64;
    for row in m {
        for &v in row {
            let s = v * inv;
            sum += s * s;
        }
    }
    max_abs * sum.sqrt()
}

fn inverse_transpose_3x3(m: &Matrix3) -> Result<Matrix3, BlockError> {
    let det = det3(m);
    if !det.is_finite() || det.abs() <= 1e-30 {
        return Err(BlockError::SingularTransform);
    }
    let [[a00, a01, a02], [a10, a11, a12], [a20, a21, a22]] = *m;
    let inv_det = 1.0 / det;
    let result = [
        [
            (a11 * a22 - a12 * a21) * inv_det,
            (a12 * a20 - a10 * a22) * inv_det,
            (a10 * a21 - a11 * a20) * inv_det,
        ],
        [
            (a02 * a21 - a01 * a22) * inv_det,
            (a00 * a22 - a02 * a20) * inv_det,
            (a01 * a20 - a00 * a21) * inv_det,
        ],
        [
            (a01 * a12 - a02 * a11) * inv_det,
            (a02 * a10 - a00 * a12) * inv_det,
            (a00 * a11 - a01 * a10) * inv_det,
        ],
    ];
    for row in &result {
        for &v in row {
            if !v.is_finite() {
                return Err(BlockError::SingularTransform);
            }
        }
    }
    Ok(result)
}

fn polar_orthogonal_factor(linear: &Matrix3, initial_scale: f64) -> Result<Matrix3, BlockError> {
    if !initial_scale.is_finite() || initial_scale <= SINGULAR_TOLERANCE {
        return Err(BlockError::SingularTransform);
    }
    let inv_s = 1.0 / initial_scale;
    let mut q = [
        [
            linear[0][0] * inv_s,
            linear[0][1] * inv_s,
            linear[0][2] * inv_s,
        ],
        [
            linear[1][0] * inv_s,
            linear[1][1] * inv_s,
            linear[1][2] * inv_s,
        ],
        [
            linear[2][0] * inv_s,
            linear[2][1] * inv_s,
            linear[2][2] * inv_s,
        ],
    ];
    for _ in 0..32 {
        let inv_t = inverse_transpose_3x3(&q)?;
        let n_q = frobenius_norm(&q);
        let n_inv_t = frobenius_norm(&inv_t);
        if !n_q.is_finite() || !n_inv_t.is_finite() || n_q <= 1e-30 || n_inv_t <= 1e-30 {
            return Err(BlockError::SingularTransform);
        }
        let gamma = (n_inv_t / n_q).sqrt();
        let inv_gamma = 1.0 / gamma;
        let mut next = [[0.0_f64; 3]; 3];
        let mut step_diff = 0.0_f64;
        for ((row_n, row_q), row_it) in next.iter_mut().zip(q.iter()).zip(inv_t.iter()) {
            for ((cell_n, &cell_q), &cell_it) in
                row_n.iter_mut().zip(row_q.iter()).zip(row_it.iter())
            {
                let val = 0.5 * (gamma * cell_q + inv_gamma * cell_it);
                if !val.is_finite() {
                    return Err(BlockError::SingularTransform);
                }
                *cell_n = val;
                let diff = (val - cell_q).abs();
                if diff > step_diff {
                    step_diff = diff;
                }
            }
        }
        q = next;
        if step_diff <= 1e-14 {
            break;
        }
    }
    let qtq = mat3_mul(&mat3_transpose(&q), &q);
    for (r, row) in qtq.iter().enumerate() {
        for (c, &val) in row.iter().enumerate() {
            let expected = if r == c { 1.0 } else { 0.0 };
            if !val.is_finite() || (val - expected).abs() > 1e-9 {
                return Err(BlockError::SingularTransform);
            }
        }
    }
    Ok(q)
}
