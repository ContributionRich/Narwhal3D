// SPDX-License-Identifier: GPL-3.0-or-later

//! Pure-Rust block definition/instance table and exact `Insert` engine (#994).
//!
//! Deterministic across platforms: uses ordered `BTreeMap` tables only,
//! preserves exact analytic geometry without tessellation, enforces single-step Undo/Redo,
//! and validates external embedded model files before mutating document state.

use crate::sha256::digest;
use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Three-dimensional point or vector `[x, y, z]` in model space.
pub type Point3 = [f64; 3];

/// Row-major 4x4 homogeneous affine transformation matrix acting on column vectors.
pub type Matrix4 = [[f64; 4]; 4];

/// Stable unique identifier for a block definition.
pub type DefinitionId = u64;

/// Stable unique identifier for a placed block instance.
pub type InstanceId = u64;

/// Stable unique identifier for a document object.
pub type ObjectId = u64;

/// Stable unique identifier for a document group.
pub type GroupId = u64;

/// Identity 4x4 matrix.
pub const MAT4_IDENTITY: Matrix4 = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

const AXIS_NORM_EPS: f64 = 1.0e-12;
const MAX_SUGGESTIONS: usize = 5;
const MAX_FUZZY_CHARS: usize = 128;
const MAX_FUZZY_CELLS: usize = 500_000;
/// Maximum byte size accepted for an external `NWBLK1` embedded model file.
pub const MAX_EXTERNAL_MODEL_BYTES: usize = 33_554_432;

/// How `Insert` places the block contents into the document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum InsertMode {
    BlockInstance,
    Group,
    Objects,
}

/// How scale factors are specified at the prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScaleMode {
    Uniform,
    Xyz,
}

/// How an incoming external definition resolves a name collision with an existing definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConflictResolution {
    KeepExisting,
    Replace,
    KeepBoth,
}

/// Storage link mode for a block definition. Only embedded definitions are supported.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DefinitionLinkMode {
    Embedded,
}

/// Exact analytic surface kind carried by B-Rep / solid faces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AnalyticFaceKind {
    Plane,
    Cylinder,
    Cone,
    Sphere,
    Torus,
    NurbsSurface,
}

impl AnalyticFaceKind {
    fn as_token(self) -> &'static str {
        match self {
            Self::Plane => "Plane",
            Self::Cylinder => "Cylinder",
            Self::Cone => "Cone",
            Self::Sphere => "Sphere",
            Self::Torus => "Torus",
            Self::NurbsSurface => "NurbsSurface",
        }
    }

    fn from_token(token: &str) -> Option<Self> {
        match token.trim() {
            "Plane" => Some(Self::Plane),
            "Cylinder" => Some(Self::Cylinder),
            "Cone" => Some(Self::Cone),
            "Sphere" => Some(Self::Sphere),
            "Torus" => Some(Self::Torus),
            "NurbsSurface" => Some(Self::NurbsSurface),
            _ => None,
        }
    }
}

/// Coarse geometry kind for an exact document object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GeometryKind {
    Point,
    Curve,
    Surface,
    Polysurface,
    Solid,
    Brep,
}

/// Exact analytic recipe preserved across `As=Objects` and `As=Group` insertion.
#[derive(Clone, Debug, PartialEq)]
pub enum AnalyticRecipe {
    Point {
        position: Point3,
    },
    Line {
        start: Point3,
        end: Point3,
    },
    Circle {
        center: Point3,
        normal: Point3,
        radius: f64,
    },
    Box {
        min: Point3,
        max: Point3,
    },
    Cylinder {
        base: Point3,
        axis: Point3,
        radius: f64,
        height: f64,
    },
    Cone {
        apex: Point3,
        axis: Point3,
        half_angle_radians: f64,
        height: f64,
    },
    Sphere {
        center: Point3,
        radius: f64,
    },
    NurbsCurve {
        degree: u32,
        control_points: Vec<[f64; 4]>,
        knots: Vec<f64>,
        closed: bool,
    },
    Brep {
        faces: Vec<AnalyticFaceKind>,
        exact_payload: Vec<u8>,
    },
}

/// Exact, non-tessellated geometry stored on a block member or document object.
#[derive(Clone, Debug, PartialEq)]
pub struct ExactGeometry {
    pub kind: GeometryKind,
    pub recipe: AnalyticRecipe,
    pub face_types: BTreeMap<AnalyticFaceKind, usize>,
    pub transform: Matrix4,
    pub is_tessellated: bool,
}

impl ExactGeometry {
    /// Construct an exact point geometry.
    pub fn point_exact(position: Point3) -> Result<Self, BlockError> {
        validate_finite_point(position, "point.position")?;
        Ok(Self {
            kind: GeometryKind::Point,
            recipe: AnalyticRecipe::Point { position },
            face_types: BTreeMap::new(),
            transform: MAT4_IDENTITY,
            is_tessellated: false,
        })
    }

    /// Construct an exact line curve geometry.
    pub fn line_exact(start: Point3, end: Point3) -> Result<Self, BlockError> {
        validate_finite_point(start, "line.start")?;
        validate_finite_point(end, "line.end")?;
        Ok(Self {
            kind: GeometryKind::Curve,
            recipe: AnalyticRecipe::Line { start, end },
            face_types: BTreeMap::new(),
            transform: MAT4_IDENTITY,
            is_tessellated: false,
        })
    }

    /// Construct an exact circle curve geometry.
    pub fn circle_exact(center: Point3, normal: Point3, radius: f64) -> Result<Self, BlockError> {
        validate_finite_point(center, "circle.center")?;
        let unit_normal = normalize_axis(normal)?;
        if !radius.is_finite() || radius <= 0.0 {
            return Err(BlockError::InvalidGeometry {
                reason: "circle radius must be finite and positive".into(),
            });
        }
        Ok(Self {
            kind: GeometryKind::Curve,
            recipe: AnalyticRecipe::Circle {
                center,
                normal: unit_normal,
                radius,
            },
            face_types: BTreeMap::new(),
            transform: MAT4_IDENTITY,
            is_tessellated: false,
        })
    }

    /// Construct an exact 6-planar-face box solid.
    pub fn box_exact(min: Point3, max: Point3) -> Result<Self, BlockError> {
        validate_finite_point(min, "box.min")?;
        validate_finite_point(max, "box.max")?;
        let [min_x, min_y, min_z] = min;
        let [max_x, max_y, max_z] = max;
        if max_x <= min_x || max_y <= min_y || max_z <= min_z {
            return Err(BlockError::InvalidGeometry {
                reason: "box max must exceed min on all axes".into(),
            });
        }
        let mut face_types = BTreeMap::new();
        face_types.insert(AnalyticFaceKind::Plane, 6);
        Ok(Self {
            kind: GeometryKind::Solid,
            recipe: AnalyticRecipe::Box { min, max },
            face_types,
            transform: MAT4_IDENTITY,
            is_tessellated: false,
        })
    }

    /// Construct an exact analytic cylinder solid (`{Plane: 2, Cylinder: 1}`).
    pub fn cylinder_exact(
        base: Point3,
        axis: Point3,
        radius: f64,
        height: f64,
    ) -> Result<Self, BlockError> {
        validate_finite_point(base, "cylinder.base")?;
        let unit_axis = normalize_axis(axis)?;
        if !radius.is_finite() || radius <= 0.0 || !height.is_finite() || height <= 0.0 {
            return Err(BlockError::InvalidGeometry {
                reason: "cylinder radius and height must be finite and positive".into(),
            });
        }
        let mut face_types = BTreeMap::new();
        face_types.insert(AnalyticFaceKind::Plane, 2);
        face_types.insert(AnalyticFaceKind::Cylinder, 1);
        Ok(Self {
            kind: GeometryKind::Solid,
            recipe: AnalyticRecipe::Cylinder {
                base,
                axis: unit_axis,
                radius,
                height,
            },
            face_types,
            transform: MAT4_IDENTITY,
            is_tessellated: false,
        })
    }

    /// Construct an exact analytic cone solid (`{Plane: 1, Cone: 1}`).
    pub fn cone_exact(
        apex: Point3,
        axis: Point3,
        half_angle_radians: f64,
        height: f64,
    ) -> Result<Self, BlockError> {
        validate_finite_point(apex, "cone.apex")?;
        let unit_axis = normalize_axis(axis)?;
        if !half_angle_radians.is_finite()
            || half_angle_radians <= 0.0
            || half_angle_radians >= core::f64::consts::FRAC_PI_2
            || !height.is_finite()
            || height <= 0.0
        {
            return Err(BlockError::InvalidGeometry {
                reason: "cone half-angle and height must be finite and valid".into(),
            });
        }
        let mut face_types = BTreeMap::new();
        face_types.insert(AnalyticFaceKind::Plane, 1);
        face_types.insert(AnalyticFaceKind::Cone, 1);
        Ok(Self {
            kind: GeometryKind::Solid,
            recipe: AnalyticRecipe::Cone {
                apex,
                axis: unit_axis,
                half_angle_radians,
                height,
            },
            face_types,
            transform: MAT4_IDENTITY,
            is_tessellated: false,
        })
    }

    /// Construct an exact analytic sphere solid (`{Sphere: 1}`).
    pub fn sphere_exact(center: Point3, radius: f64) -> Result<Self, BlockError> {
        validate_finite_point(center, "sphere.center")?;
        if !radius.is_finite() || radius <= 0.0 {
            return Err(BlockError::InvalidGeometry {
                reason: "sphere radius must be finite and positive".into(),
            });
        }
        let mut face_types = BTreeMap::new();
        face_types.insert(AnalyticFaceKind::Sphere, 1);
        Ok(Self {
            kind: GeometryKind::Solid,
            recipe: AnalyticRecipe::Sphere { center, radius },
            face_types,
            transform: MAT4_IDENTITY,
            is_tessellated: false,
        })
    }

    /// Construct an exact B-Rep geometry from explicit analytic face kinds.
    pub fn brep_exact(
        kind: GeometryKind,
        faces: Vec<AnalyticFaceKind>,
        exact_payload: Vec<u8>,
    ) -> Result<Self, BlockError> {
        if faces.is_empty() {
            return Err(BlockError::InvalidGeometry {
                reason: "brep geometry must contain at least one analytic face".into(),
            });
        }
        let mut face_types = BTreeMap::new();
        for face in &faces {
            let count = face_types.entry(*face).or_insert(0);
            *count += 1;
        }
        Ok(Self {
            kind,
            recipe: AnalyticRecipe::Brep {
                faces,
                exact_payload,
            },
            face_types,
            transform: MAT4_IDENTITY,
            is_tessellated: false,
        })
    }

    /// Return the exact face type counts (`Plane`, `Cylinder`, etc.).
    pub fn face_type_counts(&self) -> &BTreeMap<AnalyticFaceKind, usize> {
        &self.face_types
    }

    /// Apply an exact affine transform without tessellating analytic faces.
    pub fn transformed(&self, matrix: &Matrix4) -> Result<Self, BlockError> {
        if self.is_tessellated {
            return Err(BlockError::TessellatedGeometryRefused);
        }
        validate_affine_matrix(matrix, "transform")?;
        validate_affine_matrix(&self.transform, "geometry.transform")?;
        let combined = mat4_mul(matrix, &self.transform);
        validate_affine_matrix(&combined, "combined_transform")?;
        Ok(Self {
            kind: self.kind,
            recipe: self.recipe.clone(),
            face_types: self.face_types.clone(),
            transform: combined,
            is_tessellated: false,
        })
    }

    /// Map a local-recipe point into world coordinates using this object's exact transform.
    pub fn world_point(&self, local: Point3) -> Result<Point3, BlockError> {
        validate_finite_point(local, "local_point")?;
        validate_affine_matrix(&self.transform, "geometry.transform")?;
        let out = transform_point(&self.transform, local);
        validate_finite_point(out, "world_point")?;
        Ok(out)
    }

    /// Return the transformed reference origin of the recipe (base/center/start/min/apex).
    pub fn transformed_anchor(&self) -> Result<Point3, BlockError> {
        let local = match &self.recipe {
            AnalyticRecipe::Point { position } => *position,
            AnalyticRecipe::Line { start, .. } => *start,
            AnalyticRecipe::Circle { center, .. } => *center,
            AnalyticRecipe::Box { min, .. } => *min,
            AnalyticRecipe::Cylinder { base, .. } => *base,
            AnalyticRecipe::Cone { apex, .. } => *apex,
            AnalyticRecipe::Sphere { center, .. } => *center,
            AnalyticRecipe::NurbsCurve { control_points, .. } => control_points
                .first()
                .map(|[x, y, z, _]| [*x, *y, *z])
                .unwrap_or([0.0, 0.0, 0.0]),
            AnalyticRecipe::Brep { .. } => [0.0, 0.0, 0.0],
        };
        self.world_point(local)
    }
}

/// Construction-plane frame defining the local Z rotation axis.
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

    /// Validate finiteness and return the normalized Z axis.
    pub fn unit_z(&self) -> Result<Point3, BlockError> {
        validate_finite_point(self.origin, "cplane.origin")?;
        validate_finite_point(self.x_axis, "cplane.x_axis")?;
        validate_finite_point(self.y_axis, "cplane.y_axis")?;
        normalize_axis(self.z_axis)
    }
}

/// Template member owned by a [`BlockDefinition`].
#[derive(Clone, Debug, PartialEq)]
pub struct BlockMember {
    pub id: ObjectId,
    pub name: String,
    pub geometry: ExactGeometry,
    pub layer: String,
}

/// Input specification when creating or registering a block definition.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockMemberSpec {
    pub name: String,
    pub geometry: ExactGeometry,
    pub layer: String,
}

/// Reusable block definition stored in [`BlockDocument`].
#[derive(Clone, Debug, PartialEq)]
pub struct BlockDefinition {
    pub id: DefinitionId,
    pub name: String,
    pub base_point: Point3,
    pub link_mode: DefinitionLinkMode,
    pub members: Vec<BlockMember>,
}

/// Placed block instance stored in [`BlockDocument`].
#[derive(Clone, Debug, PartialEq)]
pub struct BlockInstance {
    pub id: InstanceId,
    pub definition_id: DefinitionId,
    pub definition_name: String,
    pub layer: String,
    pub insertion_point: Point3,
    pub scale: [f64; 3],
    pub angle_radians: f64,
    pub cplane_z: Point3,
    pub transform: Matrix4,
}

/// Loose or grouped exact object created in [`BlockDocument`] (e.g., via `As=Objects` or `As=Group`).
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentObject {
    pub id: ObjectId,
    pub name: String,
    pub layer: String,
    pub group_id: Option<GroupId>,
    pub geometry: ExactGeometry,
}

/// Group record created by `As=Group`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupRecord {
    pub id: GroupId,
    pub name: String,
    pub member_ids: Vec<ObjectId>,
}

/// Source selection for [`InsertRequest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InsertSource {
    DefinitionName(String),
    ExternalFile {
        path: PathBuf,
        conflict_resolution: Option<ConflictResolution>,
        expected_sha256: Option<[u8; 32]>,
    },
}

impl InsertSource {
    /// Construct an external-file source without a precomputed SHA-256 expectation.
    pub fn external_file(
        path: impl Into<PathBuf>,
        conflict_resolution: Option<ConflictResolution>,
    ) -> Self {
        Self::ExternalFile {
            path: path.into(),
            conflict_resolution,
            expected_sha256: None,
        }
    }
}

/// Request parameters for [`BlockDocument::insert_block`].
#[derive(Clone, Debug, PartialEq)]
pub struct InsertRequest {
    pub source: InsertSource,
    pub mode: InsertMode,
    pub insertion_point: Point3,
    pub scale: [f64; 3],
    pub angle_radians: f64,
    pub cplane: CPlaneFrame,
}

/// Summary of the exact state changes produced by one [`BlockDocument::insert_block`] call.
#[derive(Clone, Debug, PartialEq)]
pub struct InsertOutcome {
    pub definition_id: DefinitionId,
    pub definition_name: String,
    pub mode: InsertMode,
    pub layer: String,
    pub transform: Matrix4,
    pub created_instance_id: Option<InstanceId>,
    pub created_group_id: Option<GroupId>,
    pub created_object_ids: Vec<ObjectId>,
}

/// Errors produced by block definition/instance operations.
#[derive(Clone, Debug, PartialEq)]
pub enum BlockError {
    EmptyDefinitionName,
    UnknownDefinition {
        requested: String,
        suggestions: Vec<String>,
    },
    DuplicateDefinitionName {
        name: String,
    },
    InvalidScale {
        scale: [f64; 3],
        reason: String,
    },
    NonFiniteInput {
        field: String,
    },
    DegenerateCPlaneAxis,
    EmptyMembers {
        name: String,
    },
    InvalidGeometry {
        reason: String,
    },
    TessellatedGeometryRefused,
    FileReadFailed {
        path: String,
        reason: String,
    },
    InvalidExternalModel {
        path: String,
        reason: String,
    },
    NameConflict {
        name: String,
    },
    EmptyLayerName,
    StalePlan {
        reason: String,
    },
    NothingToUndo,
    NothingToRedo,
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyDefinitionName => write!(f, "Insert: block definition name is required"),
            Self::UnknownDefinition {
                requested,
                suggestions,
            } => {
                if suggestions.is_empty() {
                    write!(f, "Insert: block definition '{requested}' was not found")
                } else {
                    write!(
                        f,
                        "Insert: block definition '{requested}' was not found; close matches: {}",
                        suggestions.join(", ")
                    )
                }
            }
            Self::DuplicateDefinitionName { name } => {
                write!(f, "Insert: block definition '{name}' already exists")
            }
            Self::InvalidScale { scale, reason } => {
                write!(f, "Insert: invalid scale {scale:?}: {reason}")
            }
            Self::NonFiniteInput { field } => {
                write!(f, "Insert: non-finite coordinate or scalar in {field}")
            }
            Self::DegenerateCPlaneAxis => {
                write!(f, "Insert: CPlane Z axis cannot be zero-length")
            }
            Self::EmptyMembers { name } => {
                write!(f, "Insert: block definition '{name}' has no members")
            }
            Self::InvalidGeometry { reason } => write!(f, "Insert: invalid geometry: {reason}"),
            Self::TessellatedGeometryRefused => {
                write!(
                    f,
                    "Insert: tessellated geometry is refused for exact block members"
                )
            }
            Self::FileReadFailed { path, reason } => {
                write!(f, "Insert: cannot read file '{path}': {reason}")
            }
            Self::InvalidExternalModel { path, reason } => {
                write!(f, "Insert: invalid external model '{path}': {reason}")
            }
            Self::NameConflict { name } => {
                write!(
                    f,
                    "Insert: block definition '{name}' already exists; choose KeepExisting, Replace, or KeepBoth"
                )
            }
            Self::EmptyLayerName => write!(f, "Insert: layer name cannot be empty"),
            Self::StalePlan { reason } => write!(f, "Insert: stale plan: {reason}"),
            Self::NothingToUndo => write!(f, "Nothing to undo"),
            Self::NothingToRedo => write!(f, "Nothing to redo"),
        }
    }
}

impl std::error::Error for BlockError {}

#[derive(Clone, Debug, PartialEq)]
enum UndoDefinitionChange {
    None,
    Added {
        definition: BlockDefinition,
        normalized_name: String,
    },
    Replaced {
        id: DefinitionId,
        previous: BlockDefinition,
        replacement: BlockDefinition,
        updated_instances: Vec<(InstanceId, Matrix4, Matrix4)>,
    },
}

#[derive(Clone, Debug, PartialEq)]
struct UndoRecord {
    definition_change: UndoDefinitionChange,
    created_instance: Option<BlockInstance>,
    created_group: Option<GroupRecord>,
    created_objects: Vec<DocumentObject>,
}

/// Deterministic, dependency-free document block table, object/group store, and Undo stack.
#[derive(Clone, Debug)]
pub struct BlockDocument {
    definitions: BTreeMap<DefinitionId, BlockDefinition>,
    name_index: BTreeMap<String, DefinitionId>,
    instances: BTreeMap<InstanceId, BlockInstance>,
    objects: BTreeMap<ObjectId, DocumentObject>,
    groups: BTreeMap<GroupId, GroupRecord>,
    current_layer: String,
    next_definition_id: u64,
    next_instance_id: u64,
    next_object_id: u64,
    next_group_id: u64,
    undo_stack: Vec<UndoRecord>,
    redo_stack: Vec<UndoRecord>,
}

impl Default for BlockDocument {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockDocument {
    /// Create an empty document on layer `"Default"`.
    pub fn new() -> Self {
        Self {
            definitions: BTreeMap::new(),
            name_index: BTreeMap::new(),
            instances: BTreeMap::new(),
            objects: BTreeMap::new(),
            groups: BTreeMap::new(),
            current_layer: "Default".to_owned(),
            next_definition_id: 1,
            next_instance_id: 1,
            next_object_id: 1,
            next_group_id: 1,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    /// Return the current active layer name.
    pub fn current_layer(&self) -> &str {
        &self.current_layer
    }

    /// Set the current active layer name.
    pub fn set_current_layer(&mut self, layer: &str) -> Result<(), BlockError> {
        let trimmed = layer.trim();
        if trimmed.is_empty() {
            return Err(BlockError::EmptyLayerName);
        }
        self.current_layer = trimmed.to_owned();
        Ok(())
    }

    /// Define an embedded block in the document without creating an Undo record.
    pub fn define_block(
        &mut self,
        name: &str,
        base_point: Point3,
        member_specs: Vec<BlockMemberSpec>,
    ) -> Result<DefinitionId, BlockError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(BlockError::EmptyDefinitionName);
        }
        validate_finite_point(base_point, "base_point")?;
        if member_specs.is_empty() {
            return Err(BlockError::EmptyMembers {
                name: trimmed.to_owned(),
            });
        }
        let key = normalize_name_key(trimmed);
        if self.name_index.contains_key(&key) {
            return Err(BlockError::DuplicateDefinitionName {
                name: trimmed.to_owned(),
            });
        }

        let mut members = Vec::with_capacity(member_specs.len());
        let mut next_obj = self.next_object_id;
        for spec in member_specs {
            if spec.geometry.is_tessellated {
                return Err(BlockError::TessellatedGeometryRefused);
            }
            validate_affine_matrix(&spec.geometry.transform, "member.transform")?;
            let id = next_obj;
            next_obj = next_obj.saturating_add(1);
            let member_layer = if spec.layer.trim().is_empty() {
                self.current_layer.clone()
            } else {
                spec.layer.trim().to_owned()
            };
            members.push(BlockMember {
                id,
                name: spec.name,
                geometry: spec.geometry,
                layer: member_layer,
            });
        }

        let def_id = self.next_definition_id;
        self.next_definition_id = self.next_definition_id.saturating_add(1);
        self.next_object_id = next_obj;

        let def = BlockDefinition {
            id: def_id,
            name: trimmed.to_owned(),
            base_point,
            link_mode: DefinitionLinkMode::Embedded,
            members,
        };
        self.definitions.insert(def_id, def);
        self.name_index.insert(key, def_id);
        self.redo_stack.clear();
        Ok(def_id)
    }

    /// Look up a definition by name (exact match preferred, then case-insensitive).
    pub fn definition_by_name(&self, name: &str) -> Option<&BlockDefinition> {
        let trimmed = name.trim();
        if let Some(exact) = self.definitions.values().find(|def| def.name == trimmed) {
            return Some(exact);
        }
        let key = normalize_name_key(trimmed);
        self.name_index
            .get(&key)
            .and_then(|id| self.definitions.get(id))
    }

    /// Look up a definition by ID.
    pub fn definition(&self, id: DefinitionId) -> Option<&BlockDefinition> {
        self.definitions.get(&id)
    }

    /// List all definitions in deterministic ID order.
    pub fn definitions(&self) -> &BTreeMap<DefinitionId, BlockDefinition> {
        &self.definitions
    }

    /// List all placed block instances in deterministic ID order.
    pub fn instances(&self) -> &BTreeMap<InstanceId, BlockInstance> {
        &self.instances
    }

    /// List all document objects in deterministic ID order.
    pub fn objects(&self) -> &BTreeMap<ObjectId, DocumentObject> {
        &self.objects
    }

    /// List all groups in deterministic ID order.
    pub fn groups(&self) -> &BTreeMap<GroupId, GroupRecord> {
        &self.groups
    }

    /// Count live instances referencing the named block definition.
    pub fn use_count(&self, name: &str) -> Option<usize> {
        let def = self.definition_by_name(name)?;
        Some(
            self.instances
                .values()
                .filter(|inst| inst.definition_id == def.id)
                .count(),
        )
    }

    /// Number of Undo steps currently recorded.
    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    /// Number of Redo steps currently recorded.
    pub fn redo_depth(&self) -> usize {
        self.redo_stack.len()
    }

    /// Verify that a planned insertion's captured layer and definition base point still match
    /// the live document before applying.
    pub fn verify_insert_preconditions(
        &self,
        definition_name: &str,
        expected_layer: &str,
        expected_base_point: Point3,
        is_external: bool,
    ) -> Result<(), BlockError> {
        if self.current_layer != expected_layer {
            return Err(BlockError::StalePlan {
                reason: format!(
                    "active layer changed from '{expected_layer}' to '{}'",
                    self.current_layer
                ),
            });
        }
        if !is_external {
            let def = self.definition_by_name(definition_name).ok_or_else(|| {
                BlockError::UnknownDefinition {
                    requested: definition_name.to_owned(),
                    suggestions: self.suggest_definitions(definition_name),
                }
            })?;
            if def.base_point != expected_base_point {
                return Err(BlockError::StalePlan {
                    reason: format!(
                        "definition '{definition_name}' base point changed since planning"
                    ),
                });
            }
        }
        Ok(())
    }

    /// Return close-match definition names for `query`, deterministically ranked.
    pub fn suggest_definitions(&self, query: &str) -> Vec<String> {
        let names: Vec<String> = self.definitions.values().map(|d| d.name.clone()).collect();
        suggest_close_names(query, &names, MAX_SUGGESTIONS)
    }

    /// Execute one `Insert` operation atomically as a single Undo step.
    ///
    /// On any error (unknown definition, zero/non-finite scale, unreadable file, name conflict
    /// without resolution), the document, object/group/instance tables, and Undo stack remain
    /// completely unchanged.
    pub fn insert_block(&mut self, request: InsertRequest) -> Result<InsertOutcome, BlockError> {
        validate_finite_point(request.insertion_point, "insertion_point")?;
        validate_scale(request.scale)?;
        if !request.angle_radians.is_finite() {
            return Err(BlockError::NonFiniteInput {
                field: "angle_radians".into(),
            });
        }
        let unit_z = request.cplane.unit_z()?;

        // Prepare target definition and optional definition-table mutation before changing anything.
        let mut next_def_id = self.next_definition_id;
        let mut next_obj_id = self.next_object_id;

        enum TargetPlan {
            Existing(DefinitionId),
            AddNew(BlockDefinition),
            ReplaceExisting {
                id: DefinitionId,
                previous: BlockDefinition,
                replacement: BlockDefinition,
            },
        }

        let target_plan = match &request.source {
            InsertSource::DefinitionName(raw_name) => {
                let trimmed = raw_name.trim();
                if trimmed.is_empty() {
                    return Err(BlockError::EmptyDefinitionName);
                }
                match self.definition_by_name(trimmed) {
                    Some(def) => TargetPlan::Existing(def.id),
                    None => {
                        let suggestions = self.suggest_definitions(trimmed);
                        return Err(BlockError::UnknownDefinition {
                            requested: trimmed.to_owned(),
                            suggestions,
                        });
                    }
                }
            }
            InsertSource::ExternalFile {
                path,
                conflict_resolution,
                expected_sha256,
            } => {
                let mut incoming =
                    read_external_model_file(path, &mut next_obj_id, *expected_sha256)?;
                let key = normalize_name_key(&incoming.name);
                if let Some(&existing_id) = self.name_index.get(&key) {
                    let existing_def = self.definitions.get(&existing_id).ok_or_else(|| {
                        BlockError::NameConflict {
                            name: incoming.name.clone(),
                        }
                    })?;
                    let resolution =
                        conflict_resolution.ok_or_else(|| BlockError::NameConflict {
                            name: existing_def.name.clone(),
                        })?;
                    match resolution {
                        ConflictResolution::KeepExisting => TargetPlan::Existing(existing_id),
                        ConflictResolution::Replace => {
                            let replacement = BlockDefinition {
                                id: existing_id,
                                name: existing_def.name.clone(),
                                base_point: incoming.base_point,
                                link_mode: DefinitionLinkMode::Embedded,
                                members: incoming.members,
                            };
                            TargetPlan::ReplaceExisting {
                                id: existing_id,
                                previous: existing_def.clone(),
                                replacement,
                            }
                        }
                        ConflictResolution::KeepBoth => {
                            let resolved_name = self.next_available_name(&incoming.name);
                            let id = next_def_id;
                            next_def_id = next_def_id.saturating_add(1);
                            incoming.id = id;
                            incoming.name = resolved_name;
                            incoming.link_mode = DefinitionLinkMode::Embedded;
                            TargetPlan::AddNew(incoming)
                        }
                    }
                } else {
                    let id = next_def_id;
                    next_def_id = next_def_id.saturating_add(1);
                    incoming.id = id;
                    incoming.link_mode = DefinitionLinkMode::Embedded;
                    TargetPlan::AddNew(incoming)
                }
            }
        };

        let (def_id, def_name, def_base, def_members): (
            DefinitionId,
            String,
            Point3,
            Vec<BlockMember>,
        ) = match &target_plan {
            TargetPlan::Existing(id) => {
                let def = self
                    .definitions
                    .get(id)
                    .ok_or(BlockError::EmptyDefinitionName)?;
                (
                    def.id,
                    def.name.clone(),
                    def.base_point,
                    def.members.clone(),
                )
            }
            TargetPlan::AddNew(def) => (
                def.id,
                def.name.clone(),
                def.base_point,
                def.members.clone(),
            ),
            TargetPlan::ReplaceExisting { replacement, .. } => (
                replacement.id,
                replacement.name.clone(),
                replacement.base_point,
                replacement.members.clone(),
            ),
        };

        let transform = build_insert_transform(
            def_base,
            request.insertion_point,
            request.scale,
            request.angle_radians,
            unit_z,
        )?;

        // Stage created records before mutating any state.
        let mut created_instance = None;
        let mut created_group = None;
        let mut created_objects = Vec::new();
        let mut next_inst_id = self.next_instance_id;
        let mut next_grp_id = self.next_group_id;
        let target_layer = self.current_layer.clone();

        match request.mode {
            InsertMode::BlockInstance => {
                let id = next_inst_id;
                next_inst_id = next_inst_id.saturating_add(1);
                created_instance = Some(BlockInstance {
                    id,
                    definition_id: def_id,
                    definition_name: def_name.clone(),
                    layer: target_layer.clone(),
                    insertion_point: request.insertion_point,
                    scale: request.scale,
                    angle_radians: request.angle_radians,
                    cplane_z: unit_z,
                    transform,
                });
            }
            InsertMode::Group | InsertMode::Objects => {
                let group_id = if request.mode == InsertMode::Group {
                    let id = next_grp_id;
                    next_grp_id = next_grp_id.saturating_add(1);
                    Some(id)
                } else {
                    None
                };
                let mut member_ids = Vec::with_capacity(def_members.len());
                for member in &def_members {
                    let transformed_geo = member.geometry.transformed(&transform)?;
                    let obj_id = next_obj_id;
                    next_obj_id = next_obj_id.saturating_add(1);
                    member_ids.push(obj_id);
                    created_objects.push(DocumentObject {
                        id: obj_id,
                        name: member.name.clone(),
                        layer: target_layer.clone(),
                        group_id,
                        geometry: transformed_geo,
                    });
                }
                if let Some(gid) = group_id {
                    created_group = Some(GroupRecord {
                        id: gid,
                        name: def_name.clone(),
                        member_ids,
                    });
                }
            }
        }

        // Stage any existing-instance transform updates for `Replace` before mutating.
        let mut staged_replaced_transforms: Vec<(InstanceId, Matrix4, Matrix4)> = Vec::new();
        if let TargetPlan::ReplaceExisting {
            id,
            previous,
            replacement,
        } = &target_plan
        {
            if previous.base_point != replacement.base_point {
                for (inst_id, inst) in &self.instances {
                    if inst.definition_id == *id {
                        let new_transform = build_insert_transform(
                            replacement.base_point,
                            inst.insertion_point,
                            inst.scale,
                            inst.angle_radians,
                            inst.cplane_z,
                        )?;
                        staged_replaced_transforms.push((*inst_id, inst.transform, new_transform));
                    }
                }
            }
        }

        // Commit staged changes atomically.
        let definition_change = match target_plan {
            TargetPlan::Existing(_) => UndoDefinitionChange::None,
            TargetPlan::AddNew(def) => {
                let key = normalize_name_key(&def.name);
                let id = def.id;
                self.definitions.insert(id, def.clone());
                self.name_index.insert(key.clone(), id);
                UndoDefinitionChange::Added {
                    definition: def,
                    normalized_name: key,
                }
            }
            TargetPlan::ReplaceExisting {
                id,
                previous,
                replacement,
            } => {
                self.definitions.insert(id, replacement.clone());
                for (inst_id, _, new_transform) in &staged_replaced_transforms {
                    if let Some(inst) = self.instances.get_mut(inst_id) {
                        inst.transform = *new_transform;
                    }
                }
                UndoDefinitionChange::Replaced {
                    id,
                    previous,
                    replacement,
                    updated_instances: staged_replaced_transforms,
                }
            }
        };

        let created_instance_id = created_instance.as_ref().map(|inst| inst.id);
        let created_group_id = created_group.as_ref().map(|grp| grp.id);
        let created_object_ids: Vec<ObjectId> = created_objects.iter().map(|obj| obj.id).collect();

        if let Some(inst) = &created_instance {
            self.instances.insert(inst.id, inst.clone());
        }
        if let Some(grp) = &created_group {
            self.groups.insert(grp.id, grp.clone());
        }
        for obj in &created_objects {
            self.objects.insert(obj.id, obj.clone());
        }

        self.next_definition_id = next_def_id;
        self.next_instance_id = next_inst_id;
        self.next_object_id = next_obj_id;
        self.next_group_id = next_grp_id;

        self.undo_stack.push(UndoRecord {
            definition_change,
            created_instance,
            created_group,
            created_objects,
        });
        self.redo_stack.clear();

        Ok(InsertOutcome {
            definition_id: def_id,
            definition_name: def_name,
            mode: request.mode,
            layer: target_layer,
            transform,
            created_instance_id,
            created_group_id,
            created_object_ids,
        })
    }

    /// Undo the most recent `insert_block` action as a single atomic Undo step.
    pub fn undo(&mut self) -> Result<(), BlockError> {
        let record = self.undo_stack.pop().ok_or(BlockError::NothingToUndo)?;
        if let Some(inst) = &record.created_instance {
            self.instances.remove(&inst.id);
        }
        if let Some(grp) = &record.created_group {
            self.groups.remove(&grp.id);
        }
        for obj in &record.created_objects {
            self.objects.remove(&obj.id);
        }
        match &record.definition_change {
            UndoDefinitionChange::None => {}
            UndoDefinitionChange::Added {
                definition,
                normalized_name,
            } => {
                self.definitions.remove(&definition.id);
                self.name_index.remove(normalized_name);
            }
            UndoDefinitionChange::Replaced {
                id,
                previous,
                updated_instances,
                ..
            } => {
                self.definitions.insert(*id, previous.clone());
                for (inst_id, old_transform, _) in updated_instances {
                    if let Some(inst) = self.instances.get_mut(inst_id) {
                        inst.transform = *old_transform;
                    }
                }
            }
        }
        self.redo_stack.push(record);
        Ok(())
    }

    /// Redo the most recently undone `insert_block` action as a single atomic step.
    pub fn redo(&mut self) -> Result<(), BlockError> {
        let record = self.redo_stack.pop().ok_or(BlockError::NothingToRedo)?;
        match &record.definition_change {
            UndoDefinitionChange::None => {}
            UndoDefinitionChange::Added {
                definition,
                normalized_name,
            } => {
                self.definitions.insert(definition.id, definition.clone());
                self.name_index
                    .insert(normalized_name.clone(), definition.id);
            }
            UndoDefinitionChange::Replaced {
                id,
                replacement,
                updated_instances,
                ..
            } => {
                self.definitions.insert(*id, replacement.clone());
                for (inst_id, _, new_transform) in updated_instances {
                    if let Some(inst) = self.instances.get_mut(inst_id) {
                        inst.transform = *new_transform;
                    }
                }
            }
        }
        if let Some(inst) = &record.created_instance {
            self.instances.insert(inst.id, inst.clone());
        }
        if let Some(grp) = &record.created_group {
            self.groups.insert(grp.id, grp.clone());
        }
        for obj in &record.created_objects {
            self.objects.insert(obj.id, obj.clone());
        }
        self.undo_stack.push(record);
        Ok(())
    }

    fn next_available_name(&self, base_name: &str) -> String {
        let trimmed = base_name.trim();
        let mut counter: u64 = 1;
        loop {
            let candidate = format!("{trimmed} {counter:02}");
            let key = normalize_name_key(&candidate);
            if !self.name_index.contains_key(&key) {
                return candidate;
            }
            counter = counter.saturating_add(1);
        }
    }
}

/// Build the exact 4x4 homogeneous insertion transform:
/// `T(insertion) * R(angle_radians about CPlane Z) * S(sx, sy, sz) * T(-base)`.
pub fn build_insert_transform(
    base: Point3,
    insertion: Point3,
    scale: [f64; 3],
    angle_radians: f64,
    cplane_z: Point3,
) -> Result<Matrix4, BlockError> {
    validate_finite_point(base, "base_point")?;
    validate_finite_point(insertion, "insertion_point")?;
    validate_scale(scale)?;
    if !angle_radians.is_finite() {
        return Err(BlockError::NonFiniteInput {
            field: "angle_radians".into(),
        });
    }
    let unit_z = normalize_axis(cplane_z)?;

    let [bx, by, bz] = base;
    let [ix, iy, iz] = insertion;
    let [sx, sy, sz] = scale;

    let t_neg_base = translation_matrix([-bx, -by, -bz]);
    let s_mat = scale_matrix([sx, sy, sz]);
    let r_mat = rotation_axis_angle(unit_z, angle_radians);
    let t_ins = translation_matrix([ix, iy, iz]);

    let scaled = mat4_mul(&s_mat, &t_neg_base);
    let rotated = mat4_mul(&r_mat, &scaled);
    let full = mat4_mul(&t_ins, &rotated);
    validate_affine_matrix(&full, "insert_transform")?;
    Ok(full)
}

/// Multiply two 4x4 row-major matrices `a * b`.
pub fn mat4_mul(a: &Matrix4, b: &Matrix4) -> Matrix4 {
    let [a0, a1, a2, a3] = *a;
    let [[b00, b01, b02, b03], [b10, b11, b12, b13], [b20, b21, b22, b23], [b30, b31, b32, b33]] =
        *b;
    let mul_row = |ar: [f64; 4]| -> [f64; 4] {
        let [ar0, ar1, ar2, ar3] = ar;
        [
            ar0 * b00 + ar1 * b10 + ar2 * b20 + ar3 * b30,
            ar0 * b01 + ar1 * b11 + ar2 * b21 + ar3 * b31,
            ar0 * b02 + ar1 * b12 + ar2 * b22 + ar3 * b32,
            ar0 * b03 + ar1 * b13 + ar2 * b23 + ar3 * b33,
        ]
    };
    [mul_row(a0), mul_row(a1), mul_row(a2), mul_row(a3)]
}

/// Apply a 4x4 homogeneous transform matrix to a 3D point `[x, y, z, 1]^T`.
pub fn transform_point(m: &Matrix4, p: Point3) -> Point3 {
    let [[r00, r01, r02, r03], [r10, r11, r12, r13], [r20, r21, r22, r23], _] = *m;
    let [x, y, z] = p;
    [
        r00 * x + r01 * y + r02 * z + r03,
        r10 * x + r11 * y + r12 * z + r13,
        r20 * x + r21 * y + r22 * z + r23,
    ]
}

fn translation_matrix(delta: Point3) -> Matrix4 {
    let [dx, dy, dz] = delta;
    [
        [1.0, 0.0, 0.0, dx],
        [0.0, 1.0, 0.0, dy],
        [0.0, 0.0, 1.0, dz],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn scale_matrix(scale: [f64; 3]) -> Matrix4 {
    let [sx, sy, sz] = scale;
    [
        [sx, 0.0, 0.0, 0.0],
        [0.0, sy, 0.0, 0.0],
        [0.0, 0.0, sz, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn rotation_axis_angle(unit_axis: Point3, angle_radians: f64) -> Matrix4 {
    let [kx, ky, kz] = unit_axis;
    let c = angle_radians.cos();
    let s = angle_radians.sin();
    let t = 1.0 - c;
    [
        [
            c + kx * kx * t,
            kx * ky * t - kz * s,
            kx * kz * t + ky * s,
            0.0,
        ],
        [
            ky * kx * t + kz * s,
            c + ky * ky * t,
            ky * kz * t - kx * s,
            0.0,
        ],
        [
            kz * kx * t - ky * s,
            kz * ky * t + kx * s,
            c + kz * kz * t,
            0.0,
        ],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn normalize_axis(axis: Point3) -> Result<Point3, BlockError> {
    validate_finite_point(axis, "cplane.z_axis")?;
    let [x, y, z] = axis;
    let len_sq = x * x + y * y + z * z;
    if !len_sq.is_finite() {
        return Err(BlockError::NonFiniteInput {
            field: "cplane.z_axis".into(),
        });
    }
    let len = len_sq.sqrt();
    if !len.is_finite() || len <= AXIS_NORM_EPS {
        return Err(BlockError::DegenerateCPlaneAxis);
    }
    Ok([x / len, y / len, z / len])
}

fn validate_finite_point(point: Point3, field: &str) -> Result<(), BlockError> {
    let [x, y, z] = point;
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return Err(BlockError::NonFiniteInput {
            field: field.to_owned(),
        });
    }
    Ok(())
}

fn validate_affine_matrix(matrix: &Matrix4, field: &str) -> Result<(), BlockError> {
    for row in matrix {
        for value in row {
            if !value.is_finite() {
                return Err(BlockError::NonFiniteInput {
                    field: field.to_owned(),
                });
            }
        }
    }
    let [_, _, _, [r30, r31, r32, r33]] = *matrix;
    if r30 != 0.0 || r31 != 0.0 || r32 != 0.0 || r33 != 1.0 {
        return Err(BlockError::InvalidGeometry {
            reason: format!("{field} must be an affine matrix with bottom row [0, 0, 0, 1]"),
        });
    }
    Ok(())
}

/// Validate scale factors: finite and non-zero on every axis.
pub fn validate_scale(scale: [f64; 3]) -> Result<(), BlockError> {
    let [sx, sy, sz] = scale;
    if !sx.is_finite() || !sy.is_finite() || !sz.is_finite() {
        return Err(BlockError::InvalidScale {
            scale,
            reason: "scale factors must be finite".into(),
        });
    }
    if sx == 0.0 || sy == 0.0 || sz == 0.0 {
        return Err(BlockError::InvalidScale {
            scale,
            reason: "scale cannot be 0.0 on any axis".into(),
        });
    }
    Ok(())
}

fn normalize_name_key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Compute deterministic close-match suggestions from `candidates` for `query`.
pub fn suggest_close_names(query: &str, candidates: &[String], max_count: usize) -> Vec<String> {
    let q_lower = normalize_name_key(query);
    if q_lower.is_empty() || candidates.is_empty() || max_count == 0 {
        return Vec::new();
    }
    let q_chars: Vec<char> = q_lower.chars().collect();
    let max_dist = (q_chars.len().div_ceil(2)).max(2);
    let mut fuzzy_cells_used = 0usize;

    let mut ranked: BTreeMap<(u8, usize, String), String> = BTreeMap::new();
    for candidate in candidates {
        let trimmed = candidate.trim();
        if trimmed.is_empty() {
            continue;
        }
        let c_lower = normalize_name_key(trimmed);
        let c_chars: Vec<char> = c_lower.chars().collect();
        let len_diff = q_chars.len().abs_diff(c_chars.len());
        let prefix = c_lower.starts_with(&q_lower) || q_lower.starts_with(&c_lower);
        let substr = !prefix && (c_lower.contains(&q_lower) || q_lower.contains(&c_lower));
        let subseq = !prefix && !substr && is_subsequence(&q_chars, &c_chars);

        let mut dist = len_diff;
        let mut fuzzy_match = false;
        if !prefix
            && !substr
            && q_chars.len() <= MAX_FUZZY_CHARS
            && c_chars.len() <= MAX_FUZZY_CHARS
            && len_diff <= max_dist
        {
            let needed = q_chars.len().saturating_mul(c_chars.len());
            if fuzzy_cells_used.saturating_add(needed) <= MAX_FUZZY_CELLS {
                fuzzy_cells_used = fuzzy_cells_used.saturating_add(needed);
                dist = levenshtein_chars(&q_chars, &c_chars);
                fuzzy_match = dist <= max_dist;
            }
        }

        let bucket = if prefix {
            Some(0u8)
        } else if substr {
            Some(1u8)
        } else if subseq || fuzzy_match {
            Some(2u8)
        } else {
            None
        };
        if let Some(bucket) = bucket {
            ranked.insert((bucket, dist, c_lower), trimmed.to_owned());
        }
    }
    ranked.into_values().take(max_count).collect()
}

fn is_subsequence(needle: &[char], haystack: &[char]) -> bool {
    if needle.is_empty() {
        return true;
    }
    let mut idx = 0usize;
    for &ch in haystack {
        if needle.get(idx) == Some(&ch) {
            idx += 1;
            if idx == needle.len() {
                return true;
            }
        }
    }
    false
}

fn levenshtein_chars(a: &[char], b: &[char]) -> usize {
    let cols = b.len() + 1;
    let mut prev: Vec<usize> = (0..cols).collect();
    let mut curr = vec![0usize; cols];

    for (i, &ca) in a.iter().enumerate() {
        if let Some(first) = curr.get_mut(0) {
            *first = i + 1;
        }
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            let del = prev
                .get(j + 1)
                .copied()
                .unwrap_or(usize::MAX)
                .saturating_add(1);
            let ins = curr.get(j).copied().unwrap_or(usize::MAX).saturating_add(1);
            let sub = prev
                .get(j)
                .copied()
                .unwrap_or(usize::MAX)
                .saturating_add(cost);
            if let Some(cell) = curr.get_mut(j + 1) {
                *cell = del.min(ins).min(sub);
            }
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev.get(b.len()).copied().unwrap_or(0)
}

/// Encode a block definition into the deterministic `NWBLK1` embedded model file format.
pub fn encode_external_model(def: &BlockDefinition) -> Result<Vec<u8>, BlockError> {
    let trimmed = def.name.trim();
    if trimmed.is_empty() {
        return Err(BlockError::EmptyDefinitionName);
    }
    validate_finite_point(def.base_point, "base_point")?;
    if def.members.is_empty() {
        return Err(BlockError::EmptyMembers {
            name: trimmed.to_owned(),
        });
    }
    let mut out = String::new();
    let [bx, by, bz] = def.base_point;
    out.push_str("NWBLK1\n");
    out.push_str(&format!("NAME {}\n", escape_field(trimmed)));
    out.push_str(&format!("BASE {bx} {by} {bz}\n"));
    for member in &def.members {
        if member.geometry.is_tessellated {
            return Err(BlockError::TessellatedGeometryRefused);
        }
        validate_affine_matrix(&member.geometry.transform, "member.transform")?;
        let recipe_str = encode_recipe(&member.geometry)?;
        out.push_str(&format!(
            "MEMBER {}|{}|{}\n",
            escape_field(&member.name),
            escape_field(&member.layer),
            recipe_str
        ));
        if member.geometry.transform != MAT4_IDENTITY {
            let [[m00, m01, m02, m03], [m10, m11, m12, m13], [m20, m21, m22, m23], [m30, m31, m32, m33]] =
                member.geometry.transform;
            out.push_str(&format!(
                "XFORM {m00} {m01} {m02} {m03} {m10} {m11} {m12} {m13} {m20} {m21} {m22} {m23} {m30} {m31} {m32} {m33}\n"
            ));
        }
    }
    let encoded = out.into_bytes();
    if encoded.len() > MAX_EXTERNAL_MODEL_BYTES {
        return Err(BlockError::InvalidExternalModel {
            path: trimmed.to_owned(),
            reason: "encoded external model exceeds byte limit".into(),
        });
    }
    Ok(encoded)
}

fn escape_field(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '|' => out.push_str("%7C"),
            '\n' => out.push_str("%0A"),
            '\r' => out.push_str("%0D"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape_field(text: &str, path_display: &str) -> Result<String, BlockError> {
    if !text.contains('%') {
        return Ok(text.to_owned());
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0usize;
    while let Some(&b) = bytes.get(idx) {
        if b == b'%' {
            let Some(hex_slice) = bytes.get(idx + 1..idx + 3) else {
                return Err(BlockError::InvalidExternalModel {
                    path: path_display.to_owned(),
                    reason: "truncated percent-escape in metadata field".into(),
                });
            };
            let hex_str =
                std::str::from_utf8(hex_slice).map_err(|_| BlockError::InvalidExternalModel {
                    path: path_display.to_owned(),
                    reason: "invalid percent-escape in metadata field".into(),
                })?;
            let decoded =
                u8::from_str_radix(hex_str, 16).map_err(|_| BlockError::InvalidExternalModel {
                    path: path_display.to_owned(),
                    reason: "invalid hex escape in metadata field".into(),
                })?;
            out.push(decoded);
            idx += 3;
        } else {
            out.push(b);
            idx += 1;
        }
    }
    String::from_utf8(out).map_err(|_| BlockError::InvalidExternalModel {
        path: path_display.to_owned(),
        reason: "decoded metadata field is not valid UTF-8".into(),
    })
}

fn encode_recipe(geo: &ExactGeometry) -> Result<String, BlockError> {
    match &geo.recipe {
        AnalyticRecipe::Point {
            position: [x, y, z],
        } => Ok(format!("POINT {x} {y} {z}")),
        AnalyticRecipe::Line {
            start: [x1, y1, z1],
            end: [x2, y2, z2],
        } => Ok(format!("LINE {x1} {y1} {z1} {x2} {y2} {z2}")),
        AnalyticRecipe::Circle {
            center: [cx, cy, cz],
            normal: [nx, ny, nz],
            radius,
        } => Ok(format!("CIRCLE {cx} {cy} {cz} {nx} {ny} {nz} {radius}")),
        AnalyticRecipe::Box {
            min: [x1, y1, z1],
            max: [x2, y2, z2],
        } => Ok(format!("BOX {x1} {y1} {z1} {x2} {y2} {z2}")),
        AnalyticRecipe::Cylinder {
            base: [bx, by, bz],
            axis: [ax, ay, az],
            radius,
            height,
        } => Ok(format!(
            "CYLINDER {bx} {by} {bz} {ax} {ay} {az} {radius} {height}"
        )),
        AnalyticRecipe::Cone {
            apex: [ax, ay, az],
            axis: [dx, dy, dz],
            half_angle_radians,
            height,
        } => Ok(format!(
            "CONE {ax} {ay} {az} {dx} {dy} {dz} {half_angle_radians} {height}"
        )),
        AnalyticRecipe::Sphere {
            center: [cx, cy, cz],
            radius,
        } => Ok(format!("SPHERE {cx} {cy} {cz} {radius}")),
        AnalyticRecipe::Brep {
            faces,
            exact_payload,
        } => {
            let tokens: Vec<&str> = faces.iter().map(|f| f.as_token()).collect();
            let payload_hex = if exact_payload.is_empty() {
                "-".to_owned()
            } else {
                hex_encode(exact_payload)
            };
            Ok(format!(
                "BREP {} {} {}",
                geo.kind as u8,
                tokens.join(","),
                payload_hex
            ))
        }
        AnalyticRecipe::NurbsCurve { .. } => Err(BlockError::InvalidGeometry {
            reason: "NurbsCurve external model encoding is not supported in NWBLK1".into(),
        }),
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn hex_decode(text: &str, path_display: &str) -> Result<Vec<u8>, BlockError> {
    if text == "-" {
        return Ok(Vec::new());
    }
    if !text.len().is_multiple_of(2) {
        return Err(BlockError::InvalidExternalModel {
            path: path_display.to_owned(),
            reason: "BREP payload hex length must be even".into(),
        });
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    for pair in text.as_bytes().chunks_exact(2) {
        let pair_str = std::str::from_utf8(pair).map_err(|_| BlockError::InvalidExternalModel {
            path: path_display.to_owned(),
            reason: "BREP payload contains invalid UTF-8".into(),
        })?;
        let byte =
            u8::from_str_radix(pair_str, 16).map_err(|_| BlockError::InvalidExternalModel {
                path: path_display.to_owned(),
                reason: "BREP payload contains non-hex byte".into(),
            })?;
        out.push(byte);
    }
    Ok(out)
}

fn read_external_model_file(
    path: &Path,
    next_obj_id: &mut u64,
    expected_sha256: Option<[u8; 32]>,
) -> Result<BlockDefinition, BlockError> {
    let path_display = path.display().to_string();
    let mut file = File::open(path).map_err(|err| BlockError::FileReadFailed {
        path: path_display.clone(),
        reason: err.to_string(),
    })?;
    if let Ok(meta) = file.metadata() {
        if meta.len() > MAX_EXTERNAL_MODEL_BYTES as u64 {
            return Err(BlockError::InvalidExternalModel {
                path: path_display,
                reason: "external model file exceeds maximum byte limit".into(),
            });
        }
    }
    let mut probe = [0u8; 6];
    let mut probe_len = 0usize;
    while probe_len < probe.len() {
        let Some(slot) = probe.get_mut(probe_len..) else {
            break;
        };
        match file.read(slot) {
            Ok(0) => break,
            Ok(n) => probe_len += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                return Err(BlockError::FileReadFailed {
                    path: path_display,
                    reason: err.to_string(),
                });
            }
        }
    }
    if probe_len == 0 {
        return Err(BlockError::InvalidExternalModel {
            path: path_display,
            reason: "external model file is empty".into(),
        });
    }
    if probe_len < probe.len() || probe.get(..probe_len) != Some(b"NWBLK1") {
        return Err(BlockError::InvalidExternalModel {
            path: path_display,
            reason: "unrecognized external model header".into(),
        });
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&probe);
    let remaining_limit = (MAX_EXTERNAL_MODEL_BYTES - probe_len) as u64 + 1;
    file.take(remaining_limit)
        .read_to_end(&mut bytes)
        .map_err(|err| BlockError::FileReadFailed {
            path: path_display.clone(),
            reason: err.to_string(),
        })?;
    if bytes.len() > MAX_EXTERNAL_MODEL_BYTES {
        return Err(BlockError::InvalidExternalModel {
            path: path_display,
            reason: "external model file exceeds maximum byte limit".into(),
        });
    }
    if let Some(expected) = expected_sha256 {
        if digest(&bytes) != expected {
            return Err(BlockError::InvalidExternalModel {
                path: path_display,
                reason: "external model file changed since planning".into(),
            });
        }
    }
    let fallback_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("ImportedBlock");
    decode_external_model(&bytes, fallback_name, &path_display, next_obj_id)
}

/// Decode an `NWBLK1` embedded model file payload into a [`BlockDefinition`].
pub fn decode_external_model(
    bytes: &[u8],
    fallback_name: &str,
    path_display: &str,
    next_obj_id: &mut u64,
) -> Result<BlockDefinition, BlockError> {
    if bytes.len() > MAX_EXTERNAL_MODEL_BYTES {
        return Err(BlockError::InvalidExternalModel {
            path: path_display.to_owned(),
            reason: "external model file exceeds maximum byte limit".into(),
        });
    }
    let text = std::str::from_utf8(bytes).map_err(|_| BlockError::InvalidExternalModel {
        path: path_display.to_owned(),
        reason: "external model file is not valid UTF-8".into(),
    })?;
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let header = lines
        .next()
        .ok_or_else(|| BlockError::InvalidExternalModel {
            path: path_display.to_owned(),
            reason: "external model file is empty".into(),
        })?;
    if header != "NWBLK1" {
        return Err(BlockError::InvalidExternalModel {
            path: path_display.to_owned(),
            reason: "unrecognized external model header".into(),
        });
    }

    let mut name: Option<String> = None;
    let mut base_point: Option<Point3> = None;
    let mut members: Vec<BlockMember> = Vec::new();
    let mut local_next_obj = *next_obj_id;

    for line in lines {
        if let Some(rest) = line.strip_prefix("NAME ") {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                name = Some(unescape_field(trimmed, path_display)?);
            }
        } else if let Some(rest) = line.strip_prefix("BASE ") {
            let nums = parse_f64_iter(rest.split_whitespace(), 3, path_display)?;
            let [bx, by, bz] = match nums.as_slice() {
                [bx, by, bz] => [*bx, *by, *bz],
                _ => {
                    return Err(BlockError::InvalidExternalModel {
                        path: path_display.to_owned(),
                        reason: "BASE requires 3 coordinates".into(),
                    })
                }
            };
            base_point = Some([bx, by, bz]);
        } else if let Some(rest) = line.strip_prefix("MEMBER ") {
            let mut split = rest.splitn(3, '|');
            let m_name_raw = split
                .next()
                .ok_or_else(|| BlockError::InvalidExternalModel {
                    path: path_display.to_owned(),
                    reason: "MEMBER line must have name|layer|recipe".into(),
                })?;
            let m_layer_raw = split
                .next()
                .ok_or_else(|| BlockError::InvalidExternalModel {
                    path: path_display.to_owned(),
                    reason: "MEMBER line must have name|layer|recipe".into(),
                })?;
            let m_recipe = split
                .next()
                .ok_or_else(|| BlockError::InvalidExternalModel {
                    path: path_display.to_owned(),
                    reason: "MEMBER line must have name|layer|recipe".into(),
                })?;
            let m_name = unescape_field(m_name_raw.trim(), path_display)?;
            let m_layer = unescape_field(m_layer_raw.trim(), path_display)?;
            let geometry = decode_recipe(m_recipe, path_display)?;
            let id = local_next_obj;
            local_next_obj = local_next_obj.saturating_add(1);
            members.push(BlockMember {
                id,
                name: m_name,
                geometry,
                layer: if m_layer.trim().is_empty() {
                    "Default".to_owned()
                } else {
                    m_layer.trim().to_owned()
                },
            });
        } else if let Some(rest) = line.strip_prefix("XFORM ") {
            let Some(last_member) = members.last_mut() else {
                return Err(BlockError::InvalidExternalModel {
                    path: path_display.to_owned(),
                    reason: "XFORM must follow a MEMBER line".into(),
                });
            };
            let nums = parse_f64_iter(rest.split_whitespace(), 16, path_display)?;
            let matrix = match nums.as_slice() {
                [m00, m01, m02, m03, m10, m11, m12, m13, m20, m21, m22, m23, m30, m31, m32, m33] => {
                    [
                        [*m00, *m01, *m02, *m03],
                        [*m10, *m11, *m12, *m13],
                        [*m20, *m21, *m22, *m23],
                        [*m30, *m31, *m32, *m33],
                    ]
                }
                _ => {
                    return Err(BlockError::InvalidExternalModel {
                        path: path_display.to_owned(),
                        reason: "XFORM requires 16 finite numbers".into(),
                    })
                }
            };
            validate_affine_matrix(&matrix, "xform")?;
            last_member.geometry.transform = matrix;
        } else {
            return Err(BlockError::InvalidExternalModel {
                path: path_display.to_owned(),
                reason: format!("unknown record '{line}'"),
            });
        }
    }

    if members.is_empty() {
        return Err(BlockError::InvalidExternalModel {
            path: path_display.to_owned(),
            reason: "external model defines no block members".into(),
        });
    }

    let resolved_name = name
        .unwrap_or_else(|| fallback_name.to_owned())
        .trim()
        .to_owned();
    if resolved_name.is_empty() {
        return Err(BlockError::EmptyDefinitionName);
    }
    let resolved_base = base_point.unwrap_or([0.0, 0.0, 0.0]);
    validate_finite_point(resolved_base, "base_point")?;
    *next_obj_id = local_next_obj;

    Ok(BlockDefinition {
        id: 0,
        name: resolved_name,
        base_point: resolved_base,
        link_mode: DefinitionLinkMode::Embedded,
        members,
    })
}

fn parse_f64_iter<'a>(
    tokens: impl Iterator<Item = &'a str>,
    expected_len: usize,
    path_display: &str,
) -> Result<Vec<f64>, BlockError> {
    let mut out = Vec::with_capacity(expected_len);
    for token in tokens {
        if out.len() >= expected_len {
            return Err(BlockError::InvalidExternalModel {
                path: path_display.to_owned(),
                reason: format!("expected {expected_len} numbers, got too many"),
            });
        }
        let value = token
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| BlockError::InvalidExternalModel {
                path: path_display.to_owned(),
                reason: format!("invalid numeric value '{token}'"),
            })?;
        out.push(value);
    }
    if out.len() != expected_len {
        return Err(BlockError::InvalidExternalModel {
            path: path_display.to_owned(),
            reason: format!("expected {expected_len} numbers, got {}", out.len()),
        });
    }
    Ok(out)
}

fn decode_recipe(text: &str, path_display: &str) -> Result<ExactGeometry, BlockError> {
    let mut tokens = text.split_whitespace();
    let tag = tokens
        .next()
        .ok_or_else(|| BlockError::InvalidExternalModel {
            path: path_display.to_owned(),
            reason: "empty member recipe".into(),
        })?;
    match tag {
        "POINT" => match parse_f64_iter(tokens, 3, path_display)?.as_slice() {
            [x, y, z] => ExactGeometry::point_exact([*x, *y, *z]),
            _ => Err(BlockError::InvalidExternalModel {
                path: path_display.to_owned(),
                reason: "invalid POINT recipe".into(),
            }),
        },
        "LINE" => match parse_f64_iter(tokens, 6, path_display)?.as_slice() {
            [x1, y1, z1, x2, y2, z2] => ExactGeometry::line_exact([*x1, *y1, *z1], [*x2, *y2, *z2]),
            _ => Err(BlockError::InvalidExternalModel {
                path: path_display.to_owned(),
                reason: "invalid LINE recipe".into(),
            }),
        },
        "CIRCLE" => match parse_f64_iter(tokens, 7, path_display)?.as_slice() {
            [cx, cy, cz, nx, ny, nz, r] => {
                ExactGeometry::circle_exact([*cx, *cy, *cz], [*nx, *ny, *nz], *r)
            }
            _ => Err(BlockError::InvalidExternalModel {
                path: path_display.to_owned(),
                reason: "invalid CIRCLE recipe".into(),
            }),
        },
        "BOX" => match parse_f64_iter(tokens, 6, path_display)?.as_slice() {
            [x1, y1, z1, x2, y2, z2] => ExactGeometry::box_exact([*x1, *y1, *z1], [*x2, *y2, *z2]),
            _ => Err(BlockError::InvalidExternalModel {
                path: path_display.to_owned(),
                reason: "invalid BOX recipe".into(),
            }),
        },
        "CYLINDER" => match parse_f64_iter(tokens, 8, path_display)?.as_slice() {
            [bx, by, bz, ax, ay, az, r, h] => {
                ExactGeometry::cylinder_exact([*bx, *by, *bz], [*ax, *ay, *az], *r, *h)
            }
            _ => Err(BlockError::InvalidExternalModel {
                path: path_display.to_owned(),
                reason: "invalid CYLINDER recipe".into(),
            }),
        },
        "CONE" => match parse_f64_iter(tokens, 8, path_display)?.as_slice() {
            [ax, ay, az, dx, dy, dz, ha, h] => {
                ExactGeometry::cone_exact([*ax, *ay, *az], [*dx, *dy, *dz], *ha, *h)
            }
            _ => Err(BlockError::InvalidExternalModel {
                path: path_display.to_owned(),
                reason: "invalid CONE recipe".into(),
            }),
        },
        "SPHERE" => match parse_f64_iter(tokens, 4, path_display)?.as_slice() {
            [cx, cy, cz, r] => ExactGeometry::sphere_exact([*cx, *cy, *cz], *r),
            _ => Err(BlockError::InvalidExternalModel {
                path: path_display.to_owned(),
                reason: "invalid SPHERE recipe".into(),
            }),
        },
        "BREP" => {
            let kind_tok = tokens
                .next()
                .ok_or_else(|| BlockError::InvalidExternalModel {
                    path: path_display.to_owned(),
                    reason: "invalid BREP recipe".into(),
                })?;
            let faces_tok = tokens
                .next()
                .ok_or_else(|| BlockError::InvalidExternalModel {
                    path: path_display.to_owned(),
                    reason: "invalid BREP recipe".into(),
                })?;
            let payload_tok = tokens
                .next()
                .ok_or_else(|| BlockError::InvalidExternalModel {
                    path: path_display.to_owned(),
                    reason: "invalid BREP recipe".into(),
                })?;
            if tokens.next().is_some() {
                return Err(BlockError::InvalidExternalModel {
                    path: path_display.to_owned(),
                    reason: "invalid BREP recipe: excess fields".into(),
                });
            }
            let kind = match kind_tok.parse::<u8>() {
                Ok(0) => GeometryKind::Point,
                Ok(1) => GeometryKind::Curve,
                Ok(2) => GeometryKind::Surface,
                Ok(3) => GeometryKind::Polysurface,
                Ok(4) => GeometryKind::Solid,
                Ok(5) => GeometryKind::Brep,
                _ => {
                    return Err(BlockError::InvalidExternalModel {
                        path: path_display.to_owned(),
                        reason: "invalid BREP geometry kind".into(),
                    })
                }
            };
            let mut faces = Vec::new();
            for token in faces_tok.split(',') {
                let face = AnalyticFaceKind::from_token(token).ok_or_else(|| {
                    BlockError::InvalidExternalModel {
                        path: path_display.to_owned(),
                        reason: format!("unknown analytic face kind '{token}'"),
                    }
                })?;
                faces.push(face);
            }
            let exact_payload = hex_decode(payload_tok, path_display)?;
            ExactGeometry::brep_exact(kind, faces, exact_payload)
        }
        _ => Err(BlockError::InvalidExternalModel {
            path: path_display.to_owned(),
            reason: format!("unknown member recipe '{tag}'"),
        }),
    }
}
