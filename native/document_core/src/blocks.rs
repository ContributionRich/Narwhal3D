// SPDX-License-Identifier: GPL-3.0-or-later

//! Deterministic pure-Rust block definition/instance table and mirrored-transform query.
//!
//! Uses ordered maps and sets (`BTreeMap`, `BTreeSet`) exclusively so output order and
//! binary imports remain completely deterministic across platforms.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Maximum number of block definitions permitted in one table.
pub const MAX_BLOCK_DEFINITIONS: usize = 65_536;
/// Maximum number of document objects (instances + non-instances) permitted in one table.
pub const MAX_BLOCK_OBJECTS: usize = 65_536;
/// Maximum UTF-8 byte length of a block definition name.
pub const MAX_BLOCK_NAME_BYTES: usize = 16_384;

/// Stable 16-byte block definition identifier (must be non-nil).
pub type BlockDefId = [u8; 16];
/// Stable 16-byte document object identifier (must be non-nil).
pub type ObjectId = [u8; 16];

/// All-zero sentinel identifier; never valid for a definition or object.
pub const NIL_ID: [u8; 16] = [0u8; 16];

/// Structured errors returned by block table and transform validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockError {
    NilIdentity,
    DuplicateDefinition(BlockDefId),
    DuplicateObject(ObjectId),
    MissingDefinition(BlockDefId),
    InvalidName,
    LimitExceeded,
    NonFiniteTransform,
    NonAffineBottomRow,
    DeterminantOverflow,
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NilIdentity => write!(f, "block or object identifier must be non-nil"),
            Self::DuplicateDefinition(_) => write!(f, "duplicate block definition identifier"),
            Self::DuplicateObject(_) => write!(f, "duplicate document object identifier"),
            Self::MissingDefinition(_) => {
                write!(f, "block instance references an unknown definition")
            }
            Self::InvalidName => write!(f, "block definition name must be non-empty and valid"),
            Self::LimitExceeded => write!(f, "block table resource limit exceeded"),
            Self::NonFiniteTransform => {
                write!(f, "transform matrix contains NaN or infinite coordinate")
            }
            Self::NonAffineBottomRow => {
                write!(f, "transform matrix bottom row must be exact [0, 0, 0, 1]")
            }
            Self::DeterminantOverflow => {
                write!(
                    f,
                    "3x3 linear determinant overflowed or produced non-finite value"
                )
            }
        }
    }
}

impl std::error::Error for BlockError {}

/// Validated row-major 4x4 affine transform matrix with exact `[0, 0, 0, 1]` bottom row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AffineTransform4x4 {
    rows: [[f64; 4]; 4],
}

impl AffineTransform4x4 {
    /// The 4x4 identity transform.
    pub const IDENTITY: Self = Self {
        rows: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };

    /// Validates that all 16 entries are finite and the bottom row is exact `[0, 0, 0, 1]`.
    pub fn from_rows(rows: [[f64; 4]; 4]) -> Result<Self, BlockError> {
        for row in &rows {
            for value in row {
                if !value.is_finite() {
                    return Err(BlockError::NonFiniteTransform);
                }
            }
        }
        let [_, _, _, [r30, r31, r32, r33]] = rows;
        if r30 != 0.0 || r31 != 0.0 || r32 != 0.0 || r33 != 1.0 {
            return Err(BlockError::NonAffineBottomRow);
        }
        Ok(Self { rows })
    }

    /// Constructs a validated 4x4 affine transform from 16 row-major scalars.
    pub fn from_row_major_slice(values: &[f64]) -> Result<Self, BlockError> {
        if values.len() != 16 {
            return Err(BlockError::NonAffineBottomRow);
        }
        let mut iter = values.chunks_exact(4);
        let Some([a0, a1, a2, a3]) = iter.next() else {
            return Err(BlockError::NonAffineBottomRow);
        };
        let Some([b0, b1, b2, b3]) = iter.next() else {
            return Err(BlockError::NonAffineBottomRow);
        };
        let Some([c0, c1, c2, c3]) = iter.next() else {
            return Err(BlockError::NonAffineBottomRow);
        };
        let Some([d0, d1, d2, d3]) = iter.next() else {
            return Err(BlockError::NonAffineBottomRow);
        };
        Self::from_rows([
            [*a0, *a1, *a2, *a3],
            [*b0, *b1, *b2, *b3],
            [*c0, *c1, *c2, *c3],
            [*d0, *d1, *d2, *d3],
        ])
    }

    /// Returns the validated 4x4 row-major matrix entries.
    pub const fn rows(&self) -> &[[f64; 4]; 4] {
        &self.rows
    }

    /// Pure translation transform.
    pub fn translation(tx: f64, ty: f64, tz: f64) -> Result<Self, BlockError> {
        Self::from_rows([
            [1.0, 0.0, 0.0, tx],
            [0.0, 1.0, 0.0, ty],
            [0.0, 0.0, 1.0, tz],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    /// Axis-aligned scale transform.
    pub fn scale(sx: f64, sy: f64, sz: f64) -> Result<Self, BlockError> {
        Self::from_rows([
            [sx, 0.0, 0.0, 0.0],
            [0.0, sy, 0.0, 0.0],
            [0.0, 0.0, sz, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    /// Reflection across the YZ plane (`x -> -x`).
    pub const fn mirror_yz() -> Self {
        Self {
            rows: [
                [-1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }
    }

    /// Reflection across the XZ plane (`y -> -y`).
    pub const fn mirror_xz() -> Self {
        Self {
            rows: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, -1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }
    }

    /// Reflection across the XY plane (`z -> -z`).
    pub const fn mirror_xy() -> Self {
        Self {
            rows: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, -1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }
    }

    /// Householder reflection across a plane through the origin with the given normal vector.
    pub fn mirror_plane_through_origin(normal: [f64; 3]) -> Result<Self, BlockError> {
        let [nx, ny, nz] = normal;
        if !nx.is_finite() || !ny.is_finite() || !nz.is_finite() {
            return Err(BlockError::NonFiniteTransform);
        }
        let scale = nx.abs().max(ny.abs()).max(nz.abs());
        if scale == 0.0 {
            return Err(BlockError::NonFiniteTransform);
        }
        let ux = nx / scale;
        let uy = ny / scale;
        let uz = nz / scale;
        let norm_sq = ux * ux + uy * uy + uz * uz;
        if !norm_sq.is_finite() || norm_sq == 0.0 {
            return Err(BlockError::NonFiniteTransform);
        }
        let inv = 2.0 / norm_sq;
        Self::from_rows([
            [1.0 - inv * ux * ux, -inv * ux * uy, -inv * ux * uz, 0.0],
            [-inv * uy * ux, 1.0 - inv * uy * uy, -inv * uy * uz, 0.0],
            [-inv * uz * ux, -inv * uz * uy, 1.0 - inv * uz * uz, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    /// Composes `self * rhs`, validating that the resulting matrix stays finite and affine.
    pub fn compose(&self, rhs: &Self) -> Result<Self, BlockError> {
        let [a0, a1, a2, a3] = self.rows;
        let [[b00, b01, b02, b03], [b10, b11, b12, b13], [b20, b21, b22, b23], [b30, b31, b32, b33]] =
            rhs.rows;
        let mul_row = |r: [f64; 4]| -> [f64; 4] {
            let [r0, r1, r2, r3] = r;
            [
                r0 * b00 + r1 * b10 + r2 * b20 + r3 * b30,
                r0 * b01 + r1 * b11 + r2 * b21 + r3 * b31,
                r0 * b02 + r1 * b12 + r2 * b22 + r3 * b32,
                r0 * b03 + r1 * b13 + r2 * b23 + r3 * b33,
            ]
        };
        Self::from_rows([mul_row(a0), mul_row(a1), mul_row(a2), mul_row(a3)])
    }

    /// Computes the exact 3x3 linear determinant using error-free expansion arithmetic
    /// with strict finite/overflow guards.
    ///
    /// Preserves the exact determinant sign even when intermediate products round to the
    /// same `f64` value (catastrophic cancellation).
    pub fn det3x3(&self) -> Result<f64, BlockError> {
        let [[a, b, c, _], [d, e, f, _], [g, h, i, _], _] = self.rows;
        let mut acc = Vec::with_capacity(32);
        accumulate_triple_product(&mut acc, a, e, i, 1.0)?;
        accumulate_triple_product(&mut acc, a, f, h, -1.0)?;
        accumulate_triple_product(&mut acc, b, d, i, -1.0)?;
        accumulate_triple_product(&mut acc, b, f, g, 1.0)?;
        accumulate_triple_product(&mut acc, c, d, h, 1.0)?;
        accumulate_triple_product(&mut acc, c, e, g, -1.0)?;
        compress_expansion(&mut acc)?;
        let mut sum = 0.0_f64;
        for &term in &acc {
            sum += term;
            if !sum.is_finite() {
                return Err(BlockError::DeterminantOverflow);
            }
        }
        if sum == 0.0 {
            if let Some(&top) = acc.last() {
                if top != 0.0 {
                    return Ok(top);
                }
            }
        }
        Ok(sum)
    }

    /// Returns `true` iff the 3x3 linear determinant is strictly negative (`det < 0.0`).
    ///
    /// Singular (`det == 0.0` or `-0.0`) and orientation-preserving (`det > 0.0`) transforms
    /// return `Ok(false)`.
    pub fn is_mirrored(&self) -> Result<bool, BlockError> {
        let det = self.det3x3()?;
        Ok(is_mirrored_determinant(det))
    }
}

fn two_sum(a: f64, b: f64) -> Result<(f64, f64), BlockError> {
    let s = a + b;
    let b_virt = s - a;
    let a_virt = s - b_virt;
    let b_err = b - b_virt;
    let a_err = a - a_virt;
    let err = a_err + b_err;
    if !s.is_finite() || !err.is_finite() {
        return Err(BlockError::DeterminantOverflow);
    }
    Ok((s, err))
}

fn split_f64(a: f64) -> Option<(f64, f64)> {
    const SPLITTER: f64 = 134_217_729.0; // 2^27 + 1
    let c = SPLITTER * a;
    if !c.is_finite() {
        return None;
    }
    let big = c - a;
    let hi = c - big;
    let lo = a - hi;
    if !hi.is_finite() || !lo.is_finite() {
        return None;
    }
    Some((hi, lo))
}

fn two_prod(mut a: f64, mut b: f64) -> Result<(f64, f64), BlockError> {
    if a == 0.0 || b == 0.0 {
        return Ok((0.0, 0.0));
    }
    let p = a * b;
    if !p.is_finite() {
        return Err(BlockError::DeterminantOverflow);
    }
    const SCALE_DOWN: f64 = 1.0 / ((1u64 << 60) as f64);
    const SCALE_UP: f64 = (1u64 << 60) as f64;
    let (a_hi, a_lo) = match split_f64(a) {
        Some(pair) => pair,
        None => {
            if b.abs() > 1e200 {
                return Err(BlockError::DeterminantOverflow);
            }
            a *= SCALE_DOWN;
            b *= SCALE_UP;
            split_f64(a).ok_or(BlockError::DeterminantOverflow)?
        }
    };
    let (b_hi, b_lo) = match split_f64(b) {
        Some(pair) => pair,
        None => {
            if a.abs() > 1e200 {
                return Err(BlockError::DeterminantOverflow);
            }
            b *= SCALE_DOWN;
            let (ah, al) = split_f64(a * SCALE_UP).ok_or(BlockError::DeterminantOverflow)?;
            let (bh, bl) = split_f64(b).ok_or(BlockError::DeterminantOverflow)?;
            let err = ((ah * bh - p) + ah * bl + al * bh) + al * bl;
            if !err.is_finite() {
                return Err(BlockError::DeterminantOverflow);
            }
            return Ok((p, err));
        }
    };
    let err = ((a_hi * b_hi - p) + a_hi * b_lo + a_lo * b_hi) + a_lo * b_lo;
    if !err.is_finite() {
        return Err(BlockError::DeterminantOverflow);
    }
    Ok((p, err))
}

fn grow_expansion(exp: &mut Vec<f64>, value: f64) -> Result<(), BlockError> {
    if value == 0.0 {
        return Ok(());
    }
    let mut q = value;
    let mut write_idx = 0usize;
    let len = exp.len();
    for read_idx in 0..len {
        let Some(&term) = exp.get(read_idx) else {
            return Err(BlockError::DeterminantOverflow);
        };
        let (q_next, h) = two_sum(q, term)?;
        q = q_next;
        if h != 0.0 {
            if let Some(slot) = exp.get_mut(write_idx) {
                *slot = h;
            }
            write_idx += 1;
        }
    }
    exp.truncate(write_idx);
    if q != 0.0 || exp.is_empty() {
        exp.push(q);
    }
    Ok(())
}

fn compress_expansion(exp: &mut Vec<f64>) -> Result<(), BlockError> {
    if exp.len() <= 1 {
        return Ok(());
    }
    let n = exp.len();
    let Some(&(mut q)) = exp.last() else {
        return Ok(());
    };
    let mut bottom = n - 1;
    for read_idx in (0..n - 1).rev() {
        let Some(&term) = exp.get(read_idx) else {
            return Err(BlockError::DeterminantOverflow);
        };
        let (q_next, h) = two_sum(q, term)?;
        if h != 0.0 {
            if let Some(slot) = exp.get_mut(bottom) {
                *slot = q_next;
            }
            bottom = bottom.saturating_sub(1);
            q = h;
        } else {
            q = q_next;
        }
    }
    if let Some(slot) = exp.get_mut(bottom) {
        *slot = q;
    }

    let mut top = 0usize;
    let Some(&(mut q)) = exp.get(bottom) else {
        return Ok(());
    };
    for read_idx in (bottom + 1)..n {
        let Some(&term) = exp.get(read_idx) else {
            return Err(BlockError::DeterminantOverflow);
        };
        let (q_next, h) = two_sum(term, q)?;
        if h != 0.0 {
            if let Some(slot) = exp.get_mut(top) {
                *slot = h;
            }
            top += 1;
        }
        q = q_next;
    }
    if let Some(slot) = exp.get_mut(top) {
        *slot = q;
    }
    exp.truncate(top + 1);
    Ok(())
}

fn accumulate_triple_product(
    acc: &mut Vec<f64>,
    x: f64,
    y: f64,
    z: f64,
    sign: f64,
) -> Result<(), BlockError> {
    let sx = x * sign;
    if !sx.is_finite() {
        return Err(BlockError::DeterminantOverflow);
    }
    let (yz_hi, yz_lo) = two_prod(y, z)?;
    let (p1_hi, p1_lo) = two_prod(sx, yz_hi)?;
    let (p2_hi, p2_lo) = two_prod(sx, yz_lo)?;
    grow_expansion(acc, p1_lo)?;
    grow_expansion(acc, p1_hi)?;
    grow_expansion(acc, p2_lo)?;
    grow_expansion(acc, p2_hi)?;
    Ok(())
}

/// Predicate defining mirrored orientation from a finite 3x3 linear determinant.
#[inline]
pub fn is_mirrored_determinant(det: f64) -> bool {
    det < 0.0
}

/// Document visibility / lock mode of an object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectMode {
    Normal,
    Hidden,
    Locked,
}

/// One named block definition in the document definition table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockDefinition {
    pub id: BlockDefId,
    pub name: String,
}

/// Whether a document object is a block instance or a non-instance object.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DocumentObjectKind {
    BlockInstance {
        definition_id: BlockDefId,
        transform: AffineTransform4x4,
    },
    NonInstance,
}

/// One immutable object entry stored in [`BlockTable`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DocumentObject {
    pub id: ObjectId,
    pub mode: ObjectMode,
    pub kind: DocumentObjectKind,
}

/// Query result for one visible, unlocked, mirrored block instance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MirroredBlockMatch {
    pub object_id: ObjectId,
    pub definition_id: BlockDefId,
    pub determinant: f64,
}

/// Deterministic, ordered block definition and object table.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockTable {
    definitions: BTreeMap<BlockDefId, BlockDefinition>,
    objects: BTreeMap<ObjectId, DocumentObject>,
    order: Vec<ObjectId>,
}

impl BlockTable {
    /// Creates an empty block definition/object table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a block definition after validating its ID, name, and table limits.
    pub fn insert_definition(
        &mut self,
        id: BlockDefId,
        name: impl Into<String>,
    ) -> Result<(), BlockError> {
        if id == NIL_ID {
            return Err(BlockError::NilIdentity);
        }
        if self.definitions.contains_key(&id) {
            return Err(BlockError::DuplicateDefinition(id));
        }
        if self.definitions.len() >= MAX_BLOCK_DEFINITIONS {
            return Err(BlockError::LimitExceeded);
        }
        let name = name.into();
        if name.trim().is_empty() || name.len() > MAX_BLOCK_NAME_BYTES || name.contains('\0') {
            return Err(BlockError::InvalidName);
        }
        self.definitions.insert(id, BlockDefinition { id, name });
        Ok(())
    }

    /// Inserts a block instance referencing an existing definition and validated transform.
    pub fn insert_instance(
        &mut self,
        id: ObjectId,
        definition_id: BlockDefId,
        mode: ObjectMode,
        transform: AffineTransform4x4,
    ) -> Result<(), BlockError> {
        if id == NIL_ID || definition_id == NIL_ID {
            return Err(BlockError::NilIdentity);
        }
        if !self.definitions.contains_key(&definition_id) {
            return Err(BlockError::MissingDefinition(definition_id));
        }
        if self.objects.contains_key(&id) {
            return Err(BlockError::DuplicateObject(id));
        }
        if self.objects.len() >= MAX_BLOCK_OBJECTS {
            return Err(BlockError::LimitExceeded);
        }
        let _ = transform.det3x3()?;
        self.objects.insert(
            id,
            DocumentObject {
                id,
                mode,
                kind: DocumentObjectKind::BlockInstance {
                    definition_id,
                    transform,
                },
            },
        );
        self.order.push(id);
        Ok(())
    }

    /// Inserts a non-instance document object (curve, brep, point, etc.).
    pub fn insert_non_instance(
        &mut self,
        id: ObjectId,
        mode: ObjectMode,
    ) -> Result<(), BlockError> {
        if id == NIL_ID {
            return Err(BlockError::NilIdentity);
        }
        if self.objects.contains_key(&id) {
            return Err(BlockError::DuplicateObject(id));
        }
        if self.objects.len() >= MAX_BLOCK_OBJECTS {
            return Err(BlockError::LimitExceeded);
        }
        self.objects.insert(
            id,
            DocumentObject {
                id,
                mode,
                kind: DocumentObjectKind::NonInstance,
            },
        );
        self.order.push(id);
        Ok(())
    }

    /// Looks up a block definition by ID.
    pub fn definition(&self, id: &BlockDefId) -> Option<&BlockDefinition> {
        self.definitions.get(id)
    }

    /// Looks up a document object by ID.
    pub fn object(&self, id: &ObjectId) -> Option<&DocumentObject> {
        self.objects.get(id)
    }

    /// Number of registered block definitions.
    pub fn definition_count(&self) -> usize {
        self.definitions.len()
    }

    /// Total number of document objects (instances + non-instances).
    pub fn object_count(&self) -> usize {
        self.objects.len()
    }

    /// Number of block instances in the table.
    pub fn instance_count(&self) -> usize {
        self.objects
            .values()
            .filter(|obj| matches!(obj.kind, DocumentObjectKind::BlockInstance { .. }))
            .count()
    }

    /// Returns the distinct block definition IDs referenced by live instances, in sorted order.
    pub fn referenced_definition_ids(&self) -> BTreeSet<BlockDefId> {
        let mut defs = BTreeSet::new();
        for obj in self.objects.values() {
            if let DocumentObjectKind::BlockInstance { definition_id, .. } = obj.kind {
                defs.insert(definition_id);
            }
        }
        defs
    }

    /// Queries all visible, unlocked block instances whose 3x3 linear transform has `det < 0.0`,
    /// preserving insertion order deterministically.
    pub fn query_mirrored_instances(&self) -> Result<Vec<MirroredBlockMatch>, BlockError> {
        let mut matched = Vec::new();
        for id in &self.order {
            let Some(obj) = self.objects.get(id) else {
                continue;
            };
            if obj.mode != ObjectMode::Normal {
                continue;
            }
            if let DocumentObjectKind::BlockInstance {
                definition_id,
                transform,
            } = obj.kind
            {
                let det = transform.det3x3()?;
                if is_mirrored_determinant(det) {
                    matched.push(MirroredBlockMatch {
                        object_id: obj.id,
                        definition_id,
                        determinant: det,
                    });
                }
            }
        }
        Ok(matched)
    }
}
