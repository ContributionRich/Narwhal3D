// SPDX-License-Identifier: GPL-3.0-or-later

//! Deterministic block definitions, block instances, exact 4x4 affine inversion,
//! cycle detection, and `AddObjectsToBlock` document state transitions (#984).
//!
//! Uses only ordered standard-library maps/sets (`BTreeMap`/`BTreeSet`), zero
//! external dependencies, and zero panicking paths.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Stable 16-byte object identifier. All-zero is invalid.
pub type ObjectId = [u8; 16];

/// Stable 16-byte block definition identifier. All-zero is invalid.
pub type BlockDefinitionId = [u8; 16];

/// Three-dimensional point `[x, y, z]` in model or definition space.
pub type Point3 = [f64; 3];

/// Row-major 4x4 affine transformation matrix.
///
/// Indices `0..3`, `4..7`, `8..11` store the 3x3 linear block, indices `3, 7, 11`
/// store the translation column, and indices `12..16` must be `[0.0, 0.0, 0.0, 1.0]`.
pub type AffineMatrix = [f64; 16];

/// Identity 4x4 row-major affine matrix.
pub const IDENTITY_MATRIX: AffineMatrix = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

/// Determinant magnitude below which an affine 3x3 block is singular.
pub const SINGULAR_DET_THRESHOLD: f64 = 1e-300;

/// Relative Hadamard determinant ratio below which a matrix is numerically singular.
const RELATIVE_SINGULAR_RATIO: f64 = 1e-14;

/// Maximum block nesting depth traversed during cycle detection or evaluation.
pub const MAX_NESTING_DEPTH: usize = 256;

/// Maximum total records admitted in a single `add_objects_to_block` selection.
pub const MAX_SELECTION_COUNT: usize = 65_536;

/// Maximum Undo history snapshots retained by [`BlockDocument`].
pub const MAX_UNDO_RECORDS: usize = 65_536;

/// Link kind of a block definition.
///
/// Only [`BlockLinkKind::Embedded`] definitions own editable local geometry;
/// [`BlockLinkKind::Linked`] and [`BlockLinkKind::LinkedAndEmbedded`] definitions
/// reference external files and must be refused by `AddObjectsToBlock`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BlockLinkKind {
    Embedded,
    Linked,
    LinkedAndEmbedded,
}

impl BlockLinkKind {
    /// True only for purely embedded block definitions.
    pub const fn is_embedded_only(self) -> bool {
        matches!(self, Self::Embedded)
    }

    /// True when the definition links an external document.
    pub const fn is_linked(self) -> bool {
        !self.is_embedded_only()
    }
}

/// Exact analytic master geometry kind preserved across block placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AnalyticKind {
    Line,
    Circle,
    Arc,
    Sphere,
    Cylinder,
    Cone,
    Torus,
    Plane,
}

/// Exact analytic master metadata and local transform.
///
/// Adding an object carrying an analytic master into a block definition updates
/// its `transform` into definition space via `inv(picked_instance.transform)`
/// without altering or tessellating its `kind`, `recipe_id`, `recipe_valid`, or
/// `parameters`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalyticMaster {
    pub kind: AnalyticKind,
    pub recipe_id: u64,
    pub recipe_valid: bool,
    pub parameters: [f64; 4],
    pub transform: AffineMatrix,
}

/// Geometry payload of a document object in [`BlockDocument`].
#[derive(Clone, Debug, PartialEq)]
pub enum ObjectGeometry {
    Point(Point3),
    Polyline(Vec<Point3>),
    BlockInstance {
        definition_id: BlockDefinitionId,
        transform: AffineMatrix,
    },
    Analytic(AnalyticMaster),
}

/// Whether an object lives in model space or as a member of a block definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ObjectPlacement {
    ModelSpace,
    DefinitionMember(BlockDefinitionId),
}

/// One object stored in [`BlockDocument`].
#[derive(Clone, Debug, PartialEq)]
pub struct BlockObject {
    pub id: ObjectId,
    pub placement: ObjectPlacement,
    pub geometry: ObjectGeometry,
    pub revision: u64,
}

/// One block definition stored in [`BlockDocument`].
#[derive(Clone, Debug, PartialEq)]
pub struct BlockDefinition {
    pub id: BlockDefinitionId,
    pub name: String,
    pub link_kind: BlockLinkKind,
    pub base_point: Point3,
    pub member_ids: Vec<ObjectId>,
    pub revision: u64,
}

/// Evaluated world-space geometry produced by expanding a block instance.
#[derive(Clone, Debug, PartialEq)]
pub enum EvaluatedMember {
    Point {
        object_id: ObjectId,
        point: Point3,
    },
    Polyline {
        object_id: ObjectId,
        points: Vec<Point3>,
    },
    Analytic {
        object_id: ObjectId,
        master: Box<AnalyticMaster>,
        world_transform: AffineMatrix,
    },
}

/// Summary returned upon a committed [`BlockDocument::add_objects_to_block`].
#[derive(Clone, Debug, PartialEq)]
pub struct AddObjectsResult {
    pub definition_id: BlockDefinitionId,
    pub picked_instance_id: ObjectId,
    pub added_object_ids: Vec<ObjectId>,
    pub inverse_transform: AffineMatrix,
    pub new_revision: u64,
}

/// Errors returned by [`BlockDocument`] and affine transform operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockError {
    NilId,
    DuplicateId,
    MissingInstance(ObjectId),
    NotBlockInstance(ObjectId),
    InstanceNotInModelSpace(ObjectId),
    MissingDefinition(BlockDefinitionId),
    LinkedDefinitionRefused {
        definition_id: BlockDefinitionId,
        link_kind: BlockLinkKind,
    },
    EmptyObjectSelection,
    LimitExceeded,
    MissingObject(ObjectId),
    ObjectNotInModelSpace(ObjectId),
    CannotAddPickedInstanceToOwnBlock(ObjectId),
    CyclicBlockNesting {
        target_definition: BlockDefinitionId,
        offending_object: ObjectId,
        offending_definition: BlockDefinitionId,
    },
    NonFiniteTransform,
    NonAffineTransform,
    SingularTransform,
    NonFiniteGeometry,
    InvalidAnalyticMaster,
    NestingDepthExceeded,
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NilId => write!(f, "block or object identifier must not be nil"),
            Self::DuplicateId => write!(f, "duplicate block or object identifier"),
            Self::MissingInstance(id) => write!(f, "picked block instance {:02x?} does not exist", id),
            Self::NotBlockInstance(id) => {
                write!(f, "picked object {:02x?} is not a block instance", id)
            }
            Self::InstanceNotInModelSpace(id) => {
                write!(f, "picked instance {:02x?} is not in model space", id)
            }
            Self::MissingDefinition(id) => {
                write!(f, "block definition {:02x?} does not exist", id)
            }
            Self::LinkedDefinitionRefused {
                definition_id,
                link_kind,
            } => write!(
                f,
                "cannot add objects to linked block definition {:02x?} ({link_kind:?})",
                definition_id
            ),
            Self::EmptyObjectSelection => {
                write!(f, "select at least one model object to add to the block")
            }
            Self::LimitExceeded => write!(f, "block operation exceeds maximum allowed count"),
            Self::MissingObject(id) => write!(f, "selected object {:02x?} does not exist", id),
            Self::ObjectNotInModelSpace(id) => {
                write!(f, "selected object {:02x?} is not in model space", id)
            }
            Self::CannotAddPickedInstanceToOwnBlock(id) => write!(
                f,
                "cannot add picked instance {:02x?} to its own block definition",
                id
            ),
            Self::CyclicBlockNesting {
                target_definition,
                offending_object,
                offending_definition,
            } => write!(
                f,
                "adding object {:02x?} (definition {:02x?}) into definition {:02x?} would create a cyclic block nesting",
                offending_object, offending_definition, target_definition
            ),
            Self::NonFiniteTransform => write!(f, "transform contains non-finite values"),
            Self::NonAffineTransform => write!(f, "transform bottom row must be [0, 0, 0, 1]"),
            Self::SingularTransform => write!(f, "instance transform is singular and cannot be inverted"),
            Self::NonFiniteGeometry => write!(f, "geometry contains non-finite values"),
            Self::InvalidAnalyticMaster => {
                write!(f, "analytic master requires finite parameters and valid recipe")
            }
            Self::NestingDepthExceeded => write!(f, "block nesting depth exceeds limit"),
        }
    }
}

impl std::error::Error for BlockError {}

const fn is_nil_id(id: &[u8; 16]) -> bool {
    let [b0, b1, b2, b3, b4, b5, b6, b7, b8, b9, b10, b11, b12, b13, b14, b15] = *id;
    (b0 | b1 | b2 | b3 | b4 | b5 | b6 | b7 | b8 | b9 | b10 | b11 | b12 | b13 | b14 | b15) == 0
}

fn is_finite_point(p: Point3) -> bool {
    let [x, y, z] = p;
    x.is_finite() && y.is_finite() && z.is_finite()
}

/// Validates that a row-major 4x4 matrix is finite and affine (`[0, 0, 0, 1]` bottom row).
pub fn validate_affine(m: &AffineMatrix) -> Result<(), BlockError> {
    if !m.iter().all(|v| v.is_finite()) {
        return Err(BlockError::NonFiniteTransform);
    }
    let [_, _, _, _, _, _, _, _, _, _, _, _, b0, b1, b2, b3] = *m;
    if b0 != 0.0 || b1 != 0.0 || b2 != 0.0 || b3 != 1.0 {
        return Err(BlockError::NonAffineTransform);
    }
    Ok(())
}

/// Computes the exact inverse of a row-major 4x4 affine matrix.
///
/// Refuses non-finite entries, non-affine bottom rows, singular/nearly-singular
/// 3x3 linear blocks, and overflow to non-finite outputs.
pub fn invert_affine(m: &AffineMatrix) -> Result<AffineMatrix, BlockError> {
    validate_affine(m)?;
    let [a00, a01, a02, tx, a10, a11, a12, ty, a20, a21, a22, tz, _, _, _, _] = *m;

    let c00 = a11 * a22 - a12 * a21;
    let c01 = a21 * a02 - a22 * a01;
    let c02 = a01 * a12 - a02 * a11;

    let det = a00 * c00 + a01 * (a12 * a20 - a10 * a22) + a02 * (a10 * a21 - a11 * a20);
    if !det.is_finite() {
        return Err(BlockError::NonFiniteTransform);
    }
    if det.abs() < SINGULAR_DET_THRESHOLD {
        return Err(BlockError::SingularTransform);
    }

    let r0 = (a00 * a00 + a01 * a01 + a02 * a02).sqrt();
    let r1 = (a10 * a10 + a11 * a11 + a12 * a12).sqrt();
    let r2 = (a20 * a20 + a21 * a21 + a22 * a22).sqrt();
    let scale = r0 * r1 * r2;
    if scale.is_finite() && scale > 0.0 && det.abs() <= RELATIVE_SINGULAR_RATIO * scale {
        return Err(BlockError::SingularTransform);
    }

    let i00 = c00 / det;
    let i01 = c01 / det;
    let i02 = c02 / det;
    let i10 = (a12 * a20 - a10 * a22) / det;
    let i11 = (a22 * a00 - a20 * a02) / det;
    let i12 = (a02 * a10 - a00 * a12) / det;
    let i20 = (a10 * a21 - a11 * a20) / det;
    let i21 = (a20 * a01 - a21 * a00) / det;
    let i22 = (a00 * a11 - a01 * a10) / det;

    let itx = -(i00 * tx + i01 * ty + i02 * tz);
    let ity = -(i10 * tx + i11 * ty + i12 * tz);
    let itz = -(i20 * tx + i21 * ty + i22 * tz);

    let inv = [
        i00, i01, i02, itx, //
        i10, i11, i12, ity, //
        i20, i21, i22, itz, //
        0.0, 0.0, 0.0, 1.0,
    ];
    if !inv.iter().all(|v| v.is_finite()) {
        return Err(BlockError::NonFiniteTransform);
    }
    Ok(inv)
}

/// Composes two row-major 4x4 affine matrices (`lhs * rhs`).
pub fn compose_affine(lhs: &AffineMatrix, rhs: &AffineMatrix) -> Result<AffineMatrix, BlockError> {
    validate_affine(lhs)?;
    validate_affine(rhs)?;
    let [l00, l01, l02, ltx, l10, l11, l12, lty, l20, l21, l22, ltz, _, _, _, _] = *lhs;
    let [r00, r01, r02, rtx, r10, r11, r12, rty, r20, r21, r22, rtz, _, _, _, _] = *rhs;

    let out = [
        l00 * r00 + l01 * r10 + l02 * r20,
        l00 * r01 + l01 * r11 + l02 * r21,
        l00 * r02 + l01 * r12 + l02 * r22,
        l00 * rtx + l01 * rty + l02 * rtz + ltx,
        l10 * r00 + l11 * r10 + l12 * r20,
        l10 * r01 + l11 * r11 + l12 * r21,
        l10 * r02 + l11 * r12 + l12 * r22,
        l10 * rtx + l11 * rty + l12 * rtz + lty,
        l20 * r00 + l21 * r10 + l22 * r20,
        l20 * r01 + l21 * r11 + l22 * r21,
        l20 * r02 + l21 * r12 + l22 * r22,
        l20 * rtx + l21 * rty + l22 * rtz + ltz,
        0.0,
        0.0,
        0.0,
        1.0,
    ];
    if !out.iter().all(|v| v.is_finite()) {
        return Err(BlockError::NonFiniteTransform);
    }
    Ok(out)
}

/// Applies a row-major 4x4 affine matrix to a 3D point.
pub fn transform_point(m: &AffineMatrix, p: Point3) -> Result<Point3, BlockError> {
    validate_affine(m)?;
    if !is_finite_point(p) {
        return Err(BlockError::NonFiniteGeometry);
    }
    let [a00, a01, a02, tx, a10, a11, a12, ty, a20, a21, a22, tz, _, _, _, _] = *m;
    let [x, y, z] = p;
    let out = [
        a00 * x + a01 * y + a02 * z + tx,
        a10 * x + a11 * y + a12 * z + ty,
        a20 * x + a21 * y + a22 * z + tz,
    ];
    if !is_finite_point(out) {
        return Err(BlockError::NonFiniteGeometry);
    }
    Ok(out)
}

fn validate_geometry(geom: &ObjectGeometry) -> Result<(), BlockError> {
    match geom {
        ObjectGeometry::Point(p) => {
            if !is_finite_point(*p) {
                return Err(BlockError::NonFiniteGeometry);
            }
        }
        ObjectGeometry::Polyline(pts) => {
            if pts.is_empty() {
                return Err(BlockError::NonFiniteGeometry);
            }
            for &p in pts {
                if !is_finite_point(p) {
                    return Err(BlockError::NonFiniteGeometry);
                }
            }
        }
        ObjectGeometry::BlockInstance {
            definition_id,
            transform,
        } => {
            if is_nil_id(definition_id) {
                return Err(BlockError::NilId);
            }
            validate_affine(transform)?;
        }
        ObjectGeometry::Analytic(master) => {
            if !master.recipe_valid || !master.parameters.iter().all(|v| v.is_finite()) {
                return Err(BlockError::InvalidAnalyticMaster);
            }
            validate_affine(&master.transform)?;
        }
    }
    Ok(())
}

fn transform_geometry(
    geom: &ObjectGeometry,
    xform: &AffineMatrix,
) -> Result<ObjectGeometry, BlockError> {
    match geom {
        ObjectGeometry::Point(p) => Ok(ObjectGeometry::Point(transform_point(xform, *p)?)),
        ObjectGeometry::Polyline(pts) => {
            let mut out = Vec::with_capacity(pts.len());
            for &p in pts {
                out.push(transform_point(xform, p)?);
            }
            Ok(ObjectGeometry::Polyline(out))
        }
        ObjectGeometry::BlockInstance {
            definition_id,
            transform,
        } => Ok(ObjectGeometry::BlockInstance {
            definition_id: *definition_id,
            transform: compose_affine(xform, transform)?,
        }),
        ObjectGeometry::Analytic(master) => {
            if !master.recipe_valid || !master.parameters.iter().all(|v| v.is_finite()) {
                return Err(BlockError::InvalidAnalyticMaster);
            }
            let new_transform = compose_affine(xform, &master.transform)?;
            Ok(ObjectGeometry::Analytic(AnalyticMaster {
                kind: master.kind,
                recipe_id: master.recipe_id,
                recipe_valid: master.recipe_valid,
                parameters: master.parameters,
                transform: new_transform,
            }))
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct DocumentSnapshot {
    definitions: BTreeMap<BlockDefinitionId, BlockDefinition>,
    objects: BTreeMap<ObjectId, BlockObject>,
    revision: u64,
}

/// Deterministic pure-Rust document table of block definitions and objects with
/// single-action Undo/Redo support.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockDocument {
    definitions: BTreeMap<BlockDefinitionId, BlockDefinition>,
    objects: BTreeMap<ObjectId, BlockObject>,
    revision: u64,
    undo_stack: Vec<DocumentSnapshot>,
    redo_stack: Vec<DocumentSnapshot>,
}

impl Default for BlockDocument {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockDocument {
    /// Creates an empty block document at revision 1.
    pub fn new() -> Self {
        Self {
            definitions: BTreeMap::new(),
            objects: BTreeMap::new(),
            revision: 1,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    /// Current document revision.
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Number of recorded Undo steps.
    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    /// Number of recorded Redo steps.
    pub fn redo_depth(&self) -> usize {
        self.redo_stack.len()
    }

    /// Looks up a block definition by ID.
    pub fn definition(&self, id: &BlockDefinitionId) -> Option<&BlockDefinition> {
        self.definitions.get(id)
    }

    /// Looks up a document object by ID.
    pub fn object(&self, id: &ObjectId) -> Option<&BlockObject> {
        self.objects.get(id)
    }

    /// Ordered block definitions map.
    pub fn definitions(&self) -> &BTreeMap<BlockDefinitionId, BlockDefinition> {
        &self.definitions
    }

    /// Ordered document objects map.
    pub fn objects(&self) -> &BTreeMap<ObjectId, BlockObject> {
        &self.objects
    }

    /// Registers a block definition without creating an Undo record (fixture/setup).
    pub fn insert_definition(
        &mut self,
        id: BlockDefinitionId,
        name: impl Into<String>,
        link_kind: BlockLinkKind,
        base_point: Point3,
    ) -> Result<(), BlockError> {
        if is_nil_id(&id) {
            return Err(BlockError::NilId);
        }
        if !is_finite_point(base_point) {
            return Err(BlockError::NonFiniteGeometry);
        }
        if self.definitions.contains_key(&id) {
            return Err(BlockError::DuplicateId);
        }
        self.definitions.insert(
            id,
            BlockDefinition {
                id,
                name: name.into(),
                link_kind,
                base_point,
                member_ids: Vec::new(),
                revision: self.revision,
            },
        );
        Ok(())
    }

    /// Registers a model-space object without creating an Undo record (fixture/setup).
    pub fn insert_model_object(
        &mut self,
        id: ObjectId,
        geometry: ObjectGeometry,
    ) -> Result<(), BlockError> {
        if is_nil_id(&id) {
            return Err(BlockError::NilId);
        }
        if self.objects.contains_key(&id) {
            return Err(BlockError::DuplicateId);
        }
        validate_geometry(&geometry)?;
        if let ObjectGeometry::BlockInstance { definition_id, .. } = &geometry {
            if !self.definitions.contains_key(definition_id) {
                return Err(BlockError::MissingDefinition(*definition_id));
            }
        }
        self.objects.insert(
            id,
            BlockObject {
                id,
                placement: ObjectPlacement::ModelSpace,
                geometry,
                revision: self.revision,
            },
        );
        Ok(())
    }

    /// Registers a definition-member object without creating an Undo record (fixture/setup).
    pub fn insert_definition_member(
        &mut self,
        definition_id: BlockDefinitionId,
        member_id: ObjectId,
        geometry: ObjectGeometry,
    ) -> Result<(), BlockError> {
        if is_nil_id(&definition_id) || is_nil_id(&member_id) {
            return Err(BlockError::NilId);
        }
        if self.objects.contains_key(&member_id) {
            return Err(BlockError::DuplicateId);
        }
        if !self.definitions.contains_key(&definition_id) {
            return Err(BlockError::MissingDefinition(definition_id));
        }
        validate_geometry(&geometry)?;
        if let ObjectGeometry::BlockInstance {
            definition_id: child_def,
            ..
        } = &geometry
        {
            if !self.definitions.contains_key(child_def) {
                return Err(BlockError::MissingDefinition(*child_def));
            }
            if *child_def == definition_id
                || self.definition_contains_transitive(*child_def, definition_id)?
            {
                return Err(BlockError::CyclicBlockNesting {
                    target_definition: definition_id,
                    offending_object: member_id,
                    offending_definition: *child_def,
                });
            }
        }
        self.objects.insert(
            member_id,
            BlockObject {
                id: member_id,
                placement: ObjectPlacement::DefinitionMember(definition_id),
                geometry,
                revision: self.revision,
            },
        );
        if let Some(def) = self.definitions.get_mut(&definition_id) {
            def.member_ids.push(member_id);
        }
        Ok(())
    }

    /// Returns `true` if `root_def` is `target_def` or transitively references `target_def`.
    pub fn definition_contains_transitive(
        &self,
        root_def: BlockDefinitionId,
        target_def: BlockDefinitionId,
    ) -> Result<bool, BlockError> {
        if root_def == target_def {
            return Ok(true);
        }
        let mut visited = BTreeSet::new();
        let mut stack = vec![(root_def, 0usize)];
        while let Some((current_def, depth)) = stack.pop() {
            if depth > MAX_NESTING_DEPTH {
                return Err(BlockError::NestingDepthExceeded);
            }
            if !visited.insert(current_def) {
                continue;
            }
            let Some(def) = self.definitions.get(&current_def) else {
                continue;
            };
            for member_id in &def.member_ids {
                if let Some(member) = self.objects.get(member_id) {
                    if let ObjectGeometry::BlockInstance { definition_id, .. } = &member.geometry {
                        if *definition_id == target_def {
                            return Ok(true);
                        }
                        if !visited.contains(definition_id) {
                            stack.push((*definition_id, depth + 1));
                        }
                    }
                }
            }
        }
        Ok(false)
    }

    /// Adds model-space objects into the block definition referenced by `picked_instance_id`.
    ///
    /// Added objects are transformed into definition space by `inverse(picked_instance.transform)`.
    /// Any validation, link-kind, singularity, self-inclusion, or cycle failure leaves the
    /// document and Undo stack completely untouched.
    pub fn add_objects_to_block(
        &mut self,
        picked_instance_id: ObjectId,
        object_ids: &[ObjectId],
    ) -> Result<AddObjectsResult, BlockError> {
        if is_nil_id(&picked_instance_id) {
            return Err(BlockError::NilId);
        }
        if object_ids.is_empty() {
            return Err(BlockError::EmptyObjectSelection);
        }
        if object_ids.len() > MAX_SELECTION_COUNT {
            return Err(BlockError::LimitExceeded);
        }

        let Some(picked_obj) = self.objects.get(&picked_instance_id) else {
            return Err(BlockError::MissingInstance(picked_instance_id));
        };
        if picked_obj.placement != ObjectPlacement::ModelSpace {
            return Err(BlockError::InstanceNotInModelSpace(picked_instance_id));
        }
        let ObjectGeometry::BlockInstance {
            definition_id: target_def_id,
            transform: picked_transform,
        } = &picked_obj.geometry
        else {
            return Err(BlockError::NotBlockInstance(picked_instance_id));
        };
        let target_def_id = *target_def_id;
        let picked_transform = *picked_transform;

        let Some(target_def) = self.definitions.get(&target_def_id) else {
            return Err(BlockError::MissingDefinition(target_def_id));
        };
        if target_def.link_kind.is_linked() {
            return Err(BlockError::LinkedDefinitionRefused {
                definition_id: target_def_id,
                link_kind: target_def.link_kind,
            });
        }

        let inv_xform = invert_affine(&picked_transform)?;

        let mut seen = BTreeSet::new();
        let mut ordered_ids = Vec::with_capacity(object_ids.len());
        let mut staged_updates = Vec::with_capacity(object_ids.len());

        for &obj_id in object_ids {
            if is_nil_id(&obj_id) {
                return Err(BlockError::NilId);
            }
            if !seen.insert(obj_id) {
                continue;
            }
            if obj_id == picked_instance_id {
                return Err(BlockError::CannotAddPickedInstanceToOwnBlock(obj_id));
            }
            let Some(obj) = self.objects.get(&obj_id) else {
                return Err(BlockError::MissingObject(obj_id));
            };
            if obj.placement != ObjectPlacement::ModelSpace {
                return Err(BlockError::ObjectNotInModelSpace(obj_id));
            }
            if let ObjectGeometry::BlockInstance {
                definition_id: child_def_id,
                ..
            } = &obj.geometry
            {
                if self.definition_contains_transitive(*child_def_id, target_def_id)? {
                    return Err(BlockError::CyclicBlockNesting {
                        target_definition: target_def_id,
                        offending_object: obj_id,
                        offending_definition: *child_def_id,
                    });
                }
            }
            let transformed = transform_geometry(&obj.geometry, &inv_xform)?;
            ordered_ids.push(obj_id);
            staged_updates.push((obj_id, transformed));
        }

        if ordered_ids.is_empty() {
            return Err(BlockError::EmptyObjectSelection);
        }

        if self.undo_stack.len() >= MAX_UNDO_RECORDS {
            return Err(BlockError::LimitExceeded);
        }

        // All checks and transformations succeeded; commit atomically in one Undo step.
        self.undo_stack.push(DocumentSnapshot {
            definitions: self.definitions.clone(),
            objects: self.objects.clone(),
            revision: self.revision,
        });
        self.redo_stack.clear();

        let new_revision = self.revision.saturating_add(1);
        self.revision = new_revision;

        for (obj_id, new_geom) in staged_updates {
            if let Some(obj) = self.objects.get_mut(&obj_id) {
                obj.placement = ObjectPlacement::DefinitionMember(target_def_id);
                obj.geometry = new_geom;
                obj.revision = new_revision;
            }
        }
        if let Some(def) = self.definitions.get_mut(&target_def_id) {
            def.member_ids.extend(ordered_ids.iter().copied());
            def.revision = new_revision;
        }

        Ok(AddObjectsResult {
            definition_id: target_def_id,
            picked_instance_id,
            added_object_ids: ordered_ids,
            inverse_transform: inv_xform,
            new_revision,
        })
    }

    /// Undoes the most recent committed block mutation, returning `false` when empty.
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        let current = DocumentSnapshot {
            definitions: self.definitions.clone(),
            objects: self.objects.clone(),
            revision: self.revision,
        };
        self.redo_stack.push(current);
        self.definitions = prev.definitions;
        self.objects = prev.objects;
        self.revision = prev.revision;
        true
    }

    /// Redoes the most recently undone block mutation, returning `false` when empty.
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let current = DocumentSnapshot {
            definitions: self.definitions.clone(),
            objects: self.objects.clone(),
            revision: self.revision,
        };
        self.undo_stack.push(current);
        self.definitions = next.definitions;
        self.objects = next.objects;
        self.revision = next.revision;
        true
    }

    /// Evaluates all members of `instance_id` into world space, recursively expanding
    /// nested block instances with `parent_transform * member_transform`.
    pub fn evaluate_instance_geometry(
        &self,
        instance_id: ObjectId,
    ) -> Result<Vec<EvaluatedMember>, BlockError> {
        let Some(root_obj) = self.objects.get(&instance_id) else {
            return Err(BlockError::MissingInstance(instance_id));
        };
        let ObjectGeometry::BlockInstance {
            definition_id,
            transform,
        } = &root_obj.geometry
        else {
            return Err(BlockError::NotBlockInstance(instance_id));
        };
        validate_affine(transform)?;
        let mut out = Vec::new();
        let mut active_path = BTreeSet::new();
        self.eval_definition_recursive(*definition_id, *transform, 0, &mut active_path, &mut out)?;
        Ok(out)
    }

    /// Evaluates all point members (including points inside nested instances) in world space.
    pub fn evaluate_instance_points(
        &self,
        instance_id: ObjectId,
    ) -> Result<Vec<(ObjectId, Point3)>, BlockError> {
        let members = self.evaluate_instance_geometry(instance_id)?;
        let mut points = Vec::new();
        for member in members {
            if let EvaluatedMember::Point { object_id, point } = member {
                points.push((object_id, point));
            }
        }
        Ok(points)
    }

    fn eval_definition_recursive(
        &self,
        def_id: BlockDefinitionId,
        world_xform: AffineMatrix,
        depth: usize,
        active_path: &mut BTreeSet<BlockDefinitionId>,
        out: &mut Vec<EvaluatedMember>,
    ) -> Result<(), BlockError> {
        if depth > MAX_NESTING_DEPTH {
            return Err(BlockError::NestingDepthExceeded);
        }
        if !active_path.insert(def_id) {
            return Err(BlockError::CyclicBlockNesting {
                target_definition: def_id,
                offending_object: [0u8; 16],
                offending_definition: def_id,
            });
        }
        let Some(def) = self.definitions.get(&def_id) else {
            active_path.remove(&def_id);
            return Err(BlockError::MissingDefinition(def_id));
        };
        for &member_id in &def.member_ids {
            let Some(member) = self.objects.get(&member_id) else {
                active_path.remove(&def_id);
                return Err(BlockError::MissingObject(member_id));
            };
            match &member.geometry {
                ObjectGeometry::Point(p) => {
                    out.push(EvaluatedMember::Point {
                        object_id: member_id,
                        point: transform_point(&world_xform, *p)?,
                    });
                }
                ObjectGeometry::Polyline(pts) => {
                    let mut transformed = Vec::with_capacity(pts.len());
                    for &p in pts {
                        transformed.push(transform_point(&world_xform, p)?);
                    }
                    out.push(EvaluatedMember::Polyline {
                        object_id: member_id,
                        points: transformed,
                    });
                }
                ObjectGeometry::BlockInstance {
                    definition_id: child_def,
                    transform: child_xform,
                } => {
                    let composed = compose_affine(&world_xform, child_xform)?;
                    self.eval_definition_recursive(
                        *child_def,
                        composed,
                        depth + 1,
                        active_path,
                        out,
                    )?;
                }
                ObjectGeometry::Analytic(master) => {
                    let composed = compose_affine(&world_xform, &master.transform)?;
                    out.push(EvaluatedMember::Analytic {
                        object_id: member_id,
                        master: Box::new(*master),
                        world_transform: composed,
                    });
                }
            }
        }
        active_path.remove(&def_id);
        Ok(())
    }
}
