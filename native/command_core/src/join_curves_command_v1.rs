//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline V1 native command-session and packet foundation for curve-only
//! `Join` and `JoinCopy` (#695).
//!
//! Public source authority:
//! - `narwhal3d/commands.py`: `JoinCmd` and `JoinCopyCmd`
//! - `narwhal3d/bridge.py`: `join_curves`, `curve_ends`, `_polyline_vertices`,
//!   `_build_polyline_chain`, `_build_polycurve_chain`
//! - `narwhal_pure_core::joinchain`: `joinchain_packed` (the existing exact
//!   indexed curve-chaining solver)
//! - Reference documentation: `commands/join.htm`
//!
//! # Scope and Honest Activation Boundary
//!
//! This module is an **offline Rust library foundation** local to
//! `command_core`. It owns only the curve-only invocation policy for `Join`
//! and `JoinCopy` (selection ordering, 1x document tolerance, retention policy,
//! polyline vs polycurve grouping, and staged result/consume planning).
//!
//! Surface, polysurface, solid, and mixed curve+surface transactions remain
//! owned outside this lane and are explicitly refused here.
//!
//! This module does **not** allocate a production `CommandId`, alter
//! `catalog::NATIVE` / `Executor::Native`, add `#[no_mangle]` exports to
//! `application_core`, or activate Python runtime dispatch. Production
//! activation and Python retirement remain deferred until exact SDK curve
//! creation/consumption capabilities and actual-host Undo/reload checks are
//! qualified.
//!
//! # MEASURED vs OURS
//!
//! - **MEASURED** (`narwhal3d/commands.py`, `narwhal3d/bridge.py`):
//!   - Command names `"Join"` (`keep_inputs = false`) and `"JoinCopy"`
//!     (`keep_inputs = true`), one `StepKind::ObjectsMulti` step
//!     `"Select objects to join:"`, `preselect_names = 1`,
//!     `cancel_on_empty_set = true`, no command options.
//!   - Curve join threshold is **1x** document absolute tolerance (surface 2x
//!     tolerance does not apply).
//!   - Chaining preserves caller-supplied selection order and delegates to the
//!     exact `joinchain` algorithm (lowest unused seed, grow end then start,
//!     forward orientation preferred before reverse, lowest selection index on
//!     ties, closed singletons never grown, chains of length >= 2 only).
//!   - Straight-only runs become `Polyline` (`"Polyline"` base name, shared
//!     joints within 1x tolerance collapsed to one vertex); any chain with a
//!     curved member becomes a flat `PolyCurve` (`"Curve"` base name) with
//!     adjacent runs of >= 2 straight members merged into a single polyline
//!     sub-segment.
//!   - Unjoinable `Point`/`Mesh`/`SubD`/`Other` items are reported by category
//!     and skipped when >= 2 curves are present, or refused when < 2 curves.
//!   - `Join` removes consumed inputs only after all results are staged;
//!     `JoinCopy` keeps every input and consumes nothing.
//! - **OURS**:
//!   - Active-first selection ordering approximation for layer inheritance
//!     (the caller supplies the ordered selection; each result group inherits
//!     the layer of its first chain member).
//!   - Family-local `version = 1` / size-tagged wire packet schema
//!     (`PacketHeaderC`, `InputOperandRecordC`, `ResultGroupRecordC`,
//!     `ChainMemberRecordC`), bounded resource limits, `UndoPick` session-local
//!     pick rollback, optional `retained_pick_loop` preserving acknowledged
//!     action boundaries, and explicit `DisplayProxyOnly` / surface-lane
//!     refusals.

use crate::controller::Step as ControllerStep;
use crate::protocol::{Descriptor, StepKind};
use narwhal_pure_core::joinchain::{joinchain_packed, MAX_SEGMENTS as PURE_CORE_MAX_SEGMENTS};
use narwhal_pure_core::python_norm::dist3;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::mem::size_of;

/// Required V1 schema version across all inputs, events, packets, steps, and plans.
pub const SCHEMA_VERSION: u32 = 1;

/// Family discriminator (`"JCV1"` ASCII tag) for `join_curves_command_v1` packets.
pub const FAMILY_JOIN_CURVES_V1: u32 = 0x4A43_5631;

/// Operation discriminator for `Join`.
pub const OP_JOIN_CURVES_V1: u32 = 1;

/// Operation discriminator for `JoinCopy`.
pub const OP_JOIN_COPY_CURVES_V1: u32 = 2;

/// Result curve kind tag for `Polyline`.
pub const RESULT_KIND_POLYLINE: u32 = 1;

/// Result curve kind tag for `PolyCurve`.
pub const RESULT_KIND_POLYCURVE: u32 = 2;

/// Option flag bit: retain all input curves (`JoinCopy`).
pub const OPTION_FLAG_KEEP_INPUTS: u32 = 1 << 0;

/// Option flag bit: skip unjoinable non-curves (points/meshes/SubDs/other) when >= 2 curves exist.
pub const OPTION_FLAG_SKIP_UNJOINABLE_NON_CURVES: u32 = 1 << 1;

const OPTION_FLAGS_MASK: u32 = OPTION_FLAG_KEEP_INPUTS | OPTION_FLAG_SKIP_UNJOINABLE_NON_CURVES;

/// MEASURED (`narwhal3d/commands.py::_document_tolerance`): fallback default tolerance.
pub const DEFAULT_DOCUMENT_TOLERANCE: f64 = 0.01;

/// MEASURED (`narwhal3d/commands.py::JoinCmd`): step prompt text.
pub const PROMPT_SELECT_OBJECTS: &str = "Select objects to join:";

/// OURS V1 bound: maximum records across inputs, groups, or members.
pub const MAX_RECORDS: usize = 65_536;

/// OURS V1 bound: maximum planned joined result groups in one packet.
pub const MAX_RESULT_GROUPS: usize = 65_536;

/// OURS V1 bound: maximum vertices per planned polyline result.
pub const MAX_VERTICES_PER_POLYLINE: usize = 1_048_576;

/// OURS V1 bound: maximum total vertices across all polyline results in one packet.
pub const MAX_TOTAL_VERTICES: usize = 4_194_304;

/// OURS V1 bound: maximum UTF-8 byte length for any individual text field.
pub const MAX_TEXT_BYTES: usize = 16_384;

/// OURS V1 bound: maximum distinct unjoinable non-curve category strings in one packet.
pub const MAX_NOT_JOINED_CATEGORIES: usize = 16;

/// OURS V1 bound: maximum serialized packet byte length.
pub const MAX_PACKET_BYTES: usize = 33_554_432;

const NIL_ID: [u8; 16] = [0u8; 16];

/// Stable 16-byte object identifier (non-nil).
pub type ObjectId = [u8; 16];

/// Stable 16-byte document identifier (non-nil).
pub type DocumentId = [u8; 16];

/// 3D point or vector `[x, y, z]`.
pub type Point3 = [f64; 3];

/// C-ABI status codes aligned with `command_core` root constants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum AbiStatus {
    Ok = crate::OK,
    Malformed = crate::MALFORMED,
    VersionMismatch = crate::VERSION_MISMATCH,
    Capacity = crate::CAPACITY,
    Stale = crate::STALE,
    Busy = crate::BUSY,
    Failed = crate::FAILED,
    Closed = crate::CLOSED,
    Duplicate = crate::DUPLICATE,
    OutOfOrder = crate::OUT_OF_ORDER,
    Unsupported = crate::UNSUPPORTED,
    Limit = crate::LIMIT,
}

/// Paired commands owned by this curve-only family.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum JoinOperation {
    Join = OP_JOIN_CURVES_V1,
    JoinCopy = OP_JOIN_COPY_CURVES_V1,
}

impl JoinOperation {
    /// Canonical command name (`narwhal3d/commands.py`).
    pub const fn command_name(self) -> &'static str {
        match self {
            Self::Join => "Join",
            Self::JoinCopy => "JoinCopy",
        }
    }

    /// Canonical command description (`narwhal3d/commands.py`).
    pub const fn description(self) -> &'static str {
        match self {
            Self::Join => {
                "Join curves that touch end-to-end into a polyline or polycurve, and surfaces/polysurfaces that share edges into a polysurface or solid."
            }
            Self::JoinCopy => "Join copies of curves and surfaces, keeping the originals.",
        }
    }

    /// Whether inputs are preserved (`JoinCopy`) rather than consumed (`Join`).
    pub const fn keep_inputs(self) -> bool {
        match self {
            Self::Join => false,
            Self::JoinCopy => true,
        }
    }

    /// Family operation discriminator.
    pub const fn op_discriminator(self) -> u32 {
        self as u32
    }

    fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            OP_JOIN_CURVES_V1 => Some(Self::Join),
            OP_JOIN_COPY_CURVES_V1 => Some(Self::JoinCopy),
            _ => None,
        }
    }

    /// Reuses `command_core::protocol::Descriptor` so prompt text, preselection
    /// policy, and empty-set cancellation semantics match the shared protocol.
    pub fn descriptor(self) -> Descriptor {
        Descriptor {
            name: self.command_name().to_string(),
            steps: vec![(PROMPT_SELECT_OBJECTS.to_string(), StepKind::ObjectsMulti)],
            variable_points: false,
            options: Vec::new(),
            preselect_names: 1,
            cancel_on_empty_set: true,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
        }
    }
}

/// Explicit typed option values carried in inputs and serialized packets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JoinOptions {
    pub keep_inputs: bool,
    pub document_tolerance: f64,
    pub skip_unjoinable_non_curves: bool,
}

impl JoinOptions {
    /// Default compatibility options for `operation` at `document_tolerance`.
    pub const fn for_operation(operation: JoinOperation, document_tolerance: f64) -> Self {
        Self {
            keep_inputs: operation.keep_inputs(),
            document_tolerance,
            skip_unjoinable_non_curves: true,
        }
    }

    fn to_flags(self) -> u32 {
        let mut flags = 0u32;
        if self.keep_inputs {
            flags |= OPTION_FLAG_KEEP_INPUTS;
        }
        if self.skip_unjoinable_non_curves {
            flags |= OPTION_FLAG_SKIP_UNJOINABLE_NON_CURVES;
        }
        flags
    }

    fn from_flags(flags: u32, document_tolerance: f64) -> Option<Self> {
        if (flags & !OPTION_FLAGS_MASK) != 0 {
            return None;
        }
        Some(Self {
            keep_inputs: (flags & OPTION_FLAG_KEEP_INPUTS) != 0,
            document_tolerance,
            skip_unjoinable_non_curves: (flags & OPTION_FLAG_SKIP_UNJOINABLE_NON_CURVES) != 0,
        })
    }

    fn validate_for(self, operation: JoinOperation) -> Result<(), Error> {
        if self.keep_inputs != operation.keep_inputs() {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "JoinOptions.keep_inputs disagrees with JoinOperation",
                false,
            ));
        }
        if !self.document_tolerance.is_finite() {
            return Err(make_error(
                ErrorCode::NonFiniteValue,
                "document_tolerance must be finite",
                false,
            ));
        }
        if self.document_tolerance < 0.0 {
            return Err(make_error(
                ErrorCode::MalformedSize,
                "document_tolerance must be non-negative",
                false,
            ));
        }
        Ok(())
    }
}

/// MEASURED (`narwhal3d/commands.py::JoinCmd._tolerance`): curve join uses
/// **1x** document absolute tolerance; surface 2x tolerance must never apply.
#[inline]
fn curve_join_tolerance(document_tolerance: f64) -> f64 {
    document_tolerance
}

/// Session-local correlation envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Correlation {
    pub session_id: u64,
    pub request_id: u64,
    pub document_id: DocumentId,
    pub document_revision: u64,
}

/// Sub-object component kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComponentKind {
    Face,
    Edge,
    Vertex,
}

/// Stable sub-object component identity preserving owner identity and revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComponentRef {
    pub owner_id: ObjectId,
    pub kind: ComponentKind,
    pub occurrence: u32,
    pub revision: u64,
}

/// Geometry classification of a selected document object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum GeometryKind {
    Curve = 1,
    Point = 2,
    Surface = 3,
    Polysurface = 4,
    Solid = 5,
    Mesh = 6,
    SubD = 7,
    Other = 8,
}

impl GeometryKind {
    fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::Curve),
            2 => Some(Self::Point),
            3 => Some(Self::Surface),
            4 => Some(Self::Polysurface),
            5 => Some(Self::Solid),
            6 => Some(Self::Mesh),
            7 => Some(Self::SubD),
            8 => Some(Self::Other),
            _ => None,
        }
    }

    fn is_surface_family(self) -> bool {
        matches!(self, Self::Surface | Self::Polysurface | Self::Solid)
    }

    /// MEASURED (`narwhal3d/commands.py::JoinCmd._join_refusal`).
    fn refusal_category(self) -> Option<&'static str> {
        match self {
            Self::Mesh => Some("meshes"),
            Self::SubD => Some("SubDs"),
            Self::Point => Some("points"),
            Self::Other => Some("other objects"),
            Self::Curve | Self::Surface | Self::Polysurface | Self::Solid => None,
        }
    }
}

/// Exact curve classification facts supplied across the host boundary.
#[derive(Clone, Debug, PartialEq)]
pub enum CurveShapeFacts {
    Line {
        start: Point3,
        end: Point3,
    },
    Polyline {
        vertices: Vec<Point3>,
    },
    PolyCurve {
        is_all_straight: bool,
        straight_vertices: Vec<Point3>,
        segment_count: u32,
        start: Point3,
        end: Point3,
    },
    ExactNurbsOrArc {
        start: Point3,
        end: Point3,
        is_closed: bool,
        is_rational: bool,
        degree: u32,
    },
}

impl CurveShapeFacts {
    fn validate(&self, name: &str) -> Result<(), Error> {
        match self {
            Self::Line { start, end } => {
                if !point_is_finite(*start) || !point_is_finite(*end) {
                    return Err(make_error(
                        ErrorCode::NonFiniteValue,
                        format!("line '{name}' contains non-finite endpoint coordinates"),
                        false,
                    ));
                }
            }
            Self::Polyline { vertices } => {
                if vertices.len() < 2 {
                    return Err(make_error(
                        ErrorCode::MalformedSize,
                        format!("polyline '{name}' requires at least 2 vertices"),
                        false,
                    ));
                }
                if vertices.len() > MAX_VERTICES_PER_POLYLINE {
                    return Err(make_error(
                        ErrorCode::LimitExceeded,
                        format!("polyline '{name}' exceeds MAX_VERTICES_PER_POLYLINE"),
                        false,
                    ));
                }
                if !vertices.iter().all(|p| point_is_finite(*p)) {
                    return Err(make_error(
                        ErrorCode::NonFiniteValue,
                        format!("polyline '{name}' contains non-finite vertex coordinates"),
                        false,
                    ));
                }
            }
            Self::PolyCurve {
                is_all_straight,
                straight_vertices,
                segment_count,
                start,
                end,
            } => {
                if *segment_count == 0 {
                    return Err(make_error(
                        ErrorCode::MalformedSize,
                        format!("polycurve '{name}' requires at least 1 segment"),
                        false,
                    ));
                }
                if !point_is_finite(*start) || !point_is_finite(*end) {
                    return Err(make_error(
                        ErrorCode::NonFiniteValue,
                        format!("polycurve '{name}' contains non-finite endpoint coordinates"),
                        false,
                    ));
                }
                if *is_all_straight {
                    if straight_vertices.len() < 2 {
                        return Err(make_error(
                            ErrorCode::MalformedSize,
                            format!(
                                "straight polycurve '{name}' requires at least 2 straight vertices"
                            ),
                            false,
                        ));
                    }
                    if straight_vertices.len() > MAX_VERTICES_PER_POLYLINE {
                        return Err(make_error(
                            ErrorCode::LimitExceeded,
                            format!(
                                "straight polycurve '{name}' exceeds MAX_VERTICES_PER_POLYLINE"
                            ),
                            false,
                        ));
                    }
                    if !straight_vertices.iter().all(|p| point_is_finite(*p)) {
                        return Err(make_error(
                            ErrorCode::NonFiniteValue,
                            format!("straight polycurve '{name}' contains non-finite vertex"),
                            false,
                        ));
                    }
                    if straight_vertices.first() != Some(start)
                        || straight_vertices.last() != Some(end)
                    {
                        return Err(make_error(
                            ErrorCode::InvalidIdentity,
                            format!(
                                "straight polycurve '{name}' declared endpoints disagree with straight_vertices"
                            ),
                            false,
                        ));
                    }
                }
            }
            Self::ExactNurbsOrArc {
                start, end, degree, ..
            } => {
                if *degree == 0 {
                    return Err(make_error(
                        ErrorCode::MalformedSize,
                        format!("curve '{name}' must have degree >= 1"),
                        false,
                    ));
                }
                if !point_is_finite(*start) || !point_is_finite(*end) {
                    return Err(make_error(
                        ErrorCode::NonFiniteValue,
                        format!("curve '{name}' contains non-finite endpoint coordinates"),
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn endpoints(&self) -> Option<(Point3, Point3)> {
        match self {
            Self::Line { start, end } => Some((*start, *end)),
            Self::Polyline { vertices } => {
                let first = *vertices.first()?;
                let last = *vertices.last()?;
                Some((first, last))
            }
            Self::PolyCurve { start, end, .. } => Some((*start, *end)),
            Self::ExactNurbsOrArc { start, end, .. } => Some((*start, *end)),
        }
    }

    fn straight_vertices(&self) -> Option<Vec<Point3>> {
        match self {
            Self::Line { start, end } => Some(vec![*start, *end]),
            Self::Polyline { vertices } => Some(vertices.clone()),
            Self::PolyCurve {
                is_all_straight: true,
                straight_vertices,
                ..
            } => Some(straight_vertices.clone()),
            Self::PolyCurve {
                is_all_straight: false,
                ..
            }
            | Self::ExactNurbsOrArc { .. } => None,
        }
    }

    fn is_straight_polyline(&self) -> bool {
        matches!(
            self,
            Self::Line { .. }
                | Self::Polyline { .. }
                | Self::PolyCurve {
                    is_all_straight: true,
                    ..
                }
        )
    }

    fn flattened_segment_count(&self) -> u32 {
        match self {
            Self::Line { .. } | Self::Polyline { .. } | Self::ExactNurbsOrArc { .. } => 1,
            Self::PolyCurve { segment_count, .. } => *segment_count,
        }
    }
}

/// Authoritative curve capability for a selected object.
///
/// Display-proxy tessellation is explicitly distinguished and refused by name
/// so an exact curve lacking authoritative curve capability never falls back
/// to display triangles.
#[derive(Clone, Debug, PartialEq)]
pub enum CurveJoinCapability {
    ExactCurve { shape: CurveShapeFacts },
    DisplayProxyOnly,
    NotACurve,
    MissingOrStale,
}

/// Immutable host-resolved selection item fact.
#[derive(Clone, Debug, PartialEq)]
pub struct CurveSelectionItem {
    pub object_id: ObjectId,
    pub revision: u64,
    pub display_name: String,
    pub layer_id: u32,
    pub kind: GeometryKind,
    pub capability: CurveJoinCapability,
    pub missing: bool,
    pub component: Option<ComponentRef>,
}

/// Captured construction-plane frame facts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CPlaneFrame {
    pub origin: Point3,
    pub x_axis: Point3,
    pub y_axis: Point3,
    pub z_axis: Point3,
}

/// Version=1 / size-tagged initial input snapshot for `Session::begin`.
#[derive(Clone, Debug, PartialEq)]
pub struct Input {
    pub schema_version: u32,
    pub struct_size: u32,
    pub reserved: u32,
    pub retained_pick_loop: bool,
    pub correlation: Correlation,
    pub operation: JoinOperation,
    pub options: JoinOptions,
    pub frame: Option<CPlaneFrame>,
    pub preselected: Vec<CurveSelectionItem>,
    pub known_objects: Vec<CurveSelectionItem>,
}

impl Input {
    /// Convenience constructor setting `schema_version = 1`, `struct_size`, and `reserved = 0`.
    pub fn new(
        correlation: Correlation,
        operation: JoinOperation,
        options: JoinOptions,
        frame: Option<CPlaneFrame>,
        preselected: Vec<CurveSelectionItem>,
        known_objects: Vec<CurveSelectionItem>,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            struct_size: size_of::<InputHeaderC>() as u32,
            reserved: 0,
            retained_pick_loop: false,
            correlation,
            operation,
            options,
            frame,
            preselected,
            known_objects,
        }
    }
}

/// Interactive input fed into `Session::feed`.
#[derive(Clone, Debug, PartialEq)]
pub enum EventValue {
    AddItems(Vec<CurveSelectionItem>),
    RefreshKnownObjects(Vec<CurveSelectionItem>),
    ConfirmSelection,
    Enter,
    Cancel,
    UndoPick,
    Text(String),
    OptionAttempt(String),
    Point(Point3),
}

/// Version=1 / size-tagged event envelope for `Session::feed`.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub schema_version: u32,
    pub struct_size: u32,
    pub reserved: u32,
    pub correlation: Correlation,
    pub value: EventValue,
}

impl Event {
    /// Convenience constructor setting `schema_version = 1`, `struct_size`, and `reserved = 0`.
    pub fn new(correlation: Correlation, value: EventValue) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            struct_size: size_of::<EventHeaderC>() as u32,
            reserved: 0,
            correlation,
            value,
        }
    }
}

/// Consumer acknowledgement for a claimed packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcknowledgeOutcome {
    Applied {
        new_revision: u64,
        created_object_ids: Vec<ObjectId>,
        created_names: Vec<String>,
        consumed_object_ids: Vec<ObjectId>,
    },
    Failed {
        revision: u64,
        reason: String,
    },
    Cancelled {
        revision: u64,
    },
}

/// Document history intent for an action or plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryIntent {
    NoNewRecord,
    ExistingSingleRecordOnApply,
}

/// Returned controller action aligned with `command_core::controller` semantics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControllerAction {
    Prompt(String),
    Log(String),
    EmitClaimablePacket { effect_id: u64, request_id: u64 },
    Finish { message: String, changed: bool },
    Cancel { message: String },
    Refuse { error: Error },
}

/// Input operand record carried in the claimable packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacketInputOperand {
    pub object_id: ObjectId,
    pub revision: u64,
    pub kind: GeometryKind,
    pub layer_id: u32,
}

/// Result curve geometry kind planned for a joined chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum ResultCurveKind {
    Polyline = RESULT_KIND_POLYLINE,
    PolyCurve = RESULT_KIND_POLYCURVE,
}

impl ResultCurveKind {
    fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            RESULT_KIND_POLYLINE => Some(Self::Polyline),
            RESULT_KIND_POLYCURVE => Some(Self::PolyCurve),
            _ => None,
        }
    }

    /// MEASURED (`narwhal3d/commands.py::JoinCmd._add_and_consume`): default base name.
    pub const fn base_name(self) -> &'static str {
        match self {
            Self::Polyline => "Polyline",
            Self::PolyCurve => "Curve",
        }
    }
}

/// One ordered chain member in a joined result group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChainMemberV1 {
    pub object_id: ObjectId,
    pub revision: u64,
    pub layer_id: u32,
    pub reverse: bool,
    pub straight_polyline: bool,
}

/// Planned flattened segment entry for a `PolyCurve` result group.
#[derive(Clone, Debug, PartialEq)]
pub enum PolyCurveSegmentPlanV1 {
    MergedStraightRun {
        member_indices: Vec<usize>,
        vertices: Vec<Point3>,
    },
    ExistingCurve {
        member_index: usize,
        source_object_id: ObjectId,
        reverse: bool,
        flattened_segment_count: u32,
    },
}

/// Planned joined curve result group descriptor.
#[derive(Clone, Debug, PartialEq)]
pub struct JoinResultGroupV1 {
    pub members: Vec<ChainMemberV1>,
    pub result_kind: ResultCurveKind,
    pub output_layer: u32,
    pub closed: bool,
    pub start: Point3,
    pub end: Point3,
    pub flattened_segment_count: u32,
    pub planned_polyline_vertices: Option<Vec<Point3>>,
    pub planned_polycurve_segments: Vec<PolyCurveSegmentPlanV1>,
}

impl JoinResultGroupV1 {
    /// Exact geometric length when `result_kind == ResultCurveKind::Polyline`.
    pub fn planned_polyline_length(&self) -> Option<f64> {
        let verts = self.planned_polyline_vertices.as_ref()?;
        if verts.len() < 2 {
            return None;
        }
        let mut total = 0.0_f64;
        for pair in verts.windows(2) {
            if let [a, b] = pair {
                total += dist3(*a, *b);
            }
        }
        Some(total)
    }
}

/// Version=1 / size-tagged claimable packet for curve-only `Join` / `JoinCopy`.
#[derive(Clone, Debug, PartialEq)]
pub struct PacketV1 {
    pub schema_version: u32,
    pub family_id: u32,
    pub operation: JoinOperation,
    pub options: JoinOptions,
    pub correlation: Correlation,
    pub effect_id: u64,
    pub ordered_inputs: Vec<PacketInputOperand>,
    pub result_groups: Vec<JoinResultGroupV1>,
    pub consume_ids: Vec<ObjectId>,
    pub leftover_curve_ids: Vec<ObjectId>,
    pub skipped_non_curves: u32,
    pub not_joined_categories: Vec<String>,
    pub history_intent: HistoryIntent,
}

/// Typed completion plan emitted after `Applied` acknowledgement.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanV1 {
    pub schema_version: u32,
    pub correlation: Correlation,
    pub effect_id: u64,
    pub operation: JoinOperation,
    pub options: JoinOptions,
    pub result_groups: Vec<JoinResultGroupV1>,
    pub created_object_ids: Vec<ObjectId>,
    pub created_names: Vec<String>,
    pub consume_ids: Vec<ObjectId>,
    pub leftover_curve_ids: Vec<ObjectId>,
    pub skipped_non_curves: u32,
    pub not_joined_categories: Vec<String>,
    pub history_intent: HistoryIntent,
    pub message: String,
}

impl PlanV1 {
    /// Validates V1 schema version, correlation, result/created/consume alignment,
    /// finiteness, and single-record Undo history intent.
    pub fn validate(&self) -> Result<(), Error> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(make_error(
                ErrorCode::UnsupportedVersion,
                format!(
                    "unsupported PlanV1 schema_version {}; expected {}",
                    self.schema_version, SCHEMA_VERSION
                ),
                false,
            ));
        }
        validate_correlation(&self.correlation)?;
        if self.effect_id == 0 {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "PlanV1 effect_id must be nonzero",
                false,
            ));
        }
        self.options.validate_for(self.operation)?;
        validate_text(&self.message, "plan message")?;
        if self.result_groups.is_empty() || self.result_groups.len() > MAX_RESULT_GROUPS {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "PlanV1 result_groups must be non-empty and within MAX_RESULT_GROUPS",
                false,
            ));
        }
        if self.created_object_ids.len() != self.result_groups.len()
            || self.created_names.len() != self.result_groups.len()
        {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "PlanV1 created_object_ids/created_names counts disagree with result_groups",
                false,
            ));
        }
        if self.history_intent != HistoryIntent::ExistingSingleRecordOnApply {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "PlanV1 must carry ExistingSingleRecordOnApply",
                false,
            ));
        }
        let mut expected_consume = Vec::new();
        let mut seen_members = BTreeSet::new();
        for g in &self.result_groups {
            validate_result_group(g, self.options.document_tolerance, None, &mut seen_members)?;
            if !self.options.keep_inputs {
                for m in &g.members {
                    expected_consume.push(m.object_id);
                }
            }
        }
        if self.consume_ids != expected_consume {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "PlanV1 consume_ids disagree with result_groups and keep_inputs",
                false,
            ));
        }
        let mut seen_created = BTreeSet::new();
        for (id, name) in self
            .created_object_ids
            .iter()
            .zip(self.created_names.iter())
        {
            if *id == NIL_ID || seen_members.contains(id) || !seen_created.insert(*id) {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "PlanV1 created_object_ids must be non-nil, unique, and distinct from members",
                    false,
                ));
            }
            if name.is_empty() {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "PlanV1 created_names entries must be non-empty",
                    false,
                ));
            }
            validate_text(name, "created_name")?;
        }
        Ok(())
    }
}

/// Typed error codes covering protocol, ABI, revision, authority, and domain refusals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    UnsupportedVersion,
    MalformedSize,
    NonZeroReserved,
    InvalidIdentity,
    DuplicateRequest,
    OutOfOrderRequest,
    StaleRevision,
    Busy,
    AlreadyComplete,
    DuplicateClaim,
    DuplicateAck,
    CapacityTooSmall,
    NonFiniteValue,
    LimitExceeded,
    UnsupportedOption,
    UnsupportedInput,
    UnresolvedObject,
    MissingOrStaleIdentity,
    MissingExactCapability,
    NotEnoughInputs,
    NoJoinableChains,
    NonCurveRejected,
    InvalidAcknowledgement,
    HostFailed,
}

impl ErrorCode {
    /// Maps each semantic/ABI error to the corresponding `AbiStatus`.
    pub const fn abi_status(self) -> AbiStatus {
        match self {
            Self::UnsupportedVersion => AbiStatus::VersionMismatch,
            Self::MalformedSize
            | Self::NonZeroReserved
            | Self::InvalidIdentity
            | Self::NonFiniteValue
            | Self::InvalidAcknowledgement => AbiStatus::Malformed,
            Self::DuplicateRequest | Self::DuplicateClaim | Self::DuplicateAck => {
                AbiStatus::Duplicate
            }
            Self::OutOfOrderRequest => AbiStatus::OutOfOrder,
            Self::StaleRevision | Self::MissingOrStaleIdentity => AbiStatus::Stale,
            Self::Busy => AbiStatus::Busy,
            Self::AlreadyComplete => AbiStatus::Closed,
            Self::CapacityTooSmall => AbiStatus::Capacity,
            Self::LimitExceeded => AbiStatus::Limit,
            Self::UnsupportedOption
            | Self::UnsupportedInput
            | Self::MissingExactCapability
            | Self::NotEnoughInputs
            | Self::NoJoinableChains
            | Self::NonCurveRejected
            | Self::UnresolvedObject => AbiStatus::Unsupported,
            Self::HostFailed => AbiStatus::Failed,
        }
    }
}

/// Structured, named error returned by session and packet validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub schema_version: u32,
    pub code: ErrorCode,
    pub diagnostic: String,
    pub retryable: bool,
}

fn make_error(code: ErrorCode, diagnostic: impl Into<String>, retryable: bool) -> Error {
    Error {
        schema_version: SCHEMA_VERSION,
        code,
        diagnostic: diagnostic.into(),
        retryable,
    }
}

/// Session transition outcome.
#[derive(Clone, Debug, PartialEq)]
pub enum StepOutcome {
    AwaitInput {
        prompt: String,
        diagnostic: Option<String>,
    },
    AwaitClaim {
        packet: PacketV1,
    },
    Done {
        plan: PlanV1,
    },
    ContinuePickLoop {
        plan: PlanV1,
        prompt: String,
    },
    Refused {
        error: Error,
        terminal: bool,
    },
    Cancelled {
        message: String,
    },
}

/// Result of one accepted `Session::begin`, `Session::feed`, or `Session::acknowledge` call.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub schema_version: u32,
    pub correlation: Correlation,
    pub history_intent: HistoryIntent,
    pub actions: Vec<ControllerAction>,
    pub outcome: StepOutcome,
}

/// Alias matching V1 naming conventions.
pub type StepV1 = Step;

impl Step {
    /// Validates V1 schema version, correlation, history intent alignment, and nested payload.
    pub fn validate(&self) -> Result<(), Error> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(make_error(
                ErrorCode::UnsupportedVersion,
                format!(
                    "unsupported Step schema_version {}; expected {}",
                    self.schema_version, SCHEMA_VERSION
                ),
                false,
            ));
        }
        validate_correlation(&self.correlation)?;
        match &self.outcome {
            StepOutcome::AwaitInput { prompt, diagnostic } => {
                if self.history_intent != HistoryIntent::NoNewRecord {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "AwaitInput step must carry HistoryIntent::NoNewRecord",
                        false,
                    ));
                }
                validate_text(prompt, "prompt")?;
                if let Some(diag) = diagnostic {
                    validate_text(diag, "diagnostic")?;
                }
            }
            StepOutcome::AwaitClaim { packet } => {
                if self.history_intent != HistoryIntent::ExistingSingleRecordOnApply {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "AwaitClaim step must carry HistoryIntent::ExistingSingleRecordOnApply",
                        false,
                    ));
                }
                if self.correlation != packet.correlation {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Step correlation disagrees with AwaitClaim packet correlation",
                        false,
                    ));
                }
                packet.validate()?;
            }
            StepOutcome::Done { plan } | StepOutcome::ContinuePickLoop { plan, .. } => {
                if self.history_intent != HistoryIntent::ExistingSingleRecordOnApply {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Done step must carry HistoryIntent::ExistingSingleRecordOnApply",
                        false,
                    ));
                }
                if self.correlation != plan.correlation {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Step correlation disagrees with PlanV1 correlation",
                        false,
                    ));
                }
                plan.validate()?;
            }
            StepOutcome::Refused { error, .. } => {
                if self.history_intent != HistoryIntent::NoNewRecord {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Refused step must carry HistoryIntent::NoNewRecord",
                        false,
                    ));
                }
                if error.schema_version != SCHEMA_VERSION {
                    return Err(make_error(
                        ErrorCode::UnsupportedVersion,
                        "Step error carries unsupported schema_version",
                        false,
                    ));
                }
            }
            StepOutcome::Cancelled { message } => {
                if self.history_intent != HistoryIntent::NoNewRecord {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "Cancelled step must carry HistoryIntent::NoNewRecord",
                        false,
                    ));
                }
                validate_text(message, "cancel message")?;
            }
        }
        Ok(())
    }

    /// Projects this transition into `command_core::controller::Step` parity shape.
    pub fn to_controller_step(&self) -> ControllerStep {
        match &self.outcome {
            StepOutcome::AwaitInput { diagnostic, .. } => ControllerStep {
                message: diagnostic.clone(),
                done: false,
            },
            StepOutcome::AwaitClaim { .. } => ControllerStep {
                message: None,
                done: false,
            },
            StepOutcome::Done { plan } => ControllerStep {
                message: Some(plan.message.clone()),
                done: true,
            },
            StepOutcome::ContinuePickLoop { plan, .. } => ControllerStep {
                message: Some(plan.message.clone()),
                done: false,
            },
            StepOutcome::Refused { error, terminal } => ControllerStep {
                message: Some(error.diagnostic.clone()),
                done: *terminal,
            },
            StepOutcome::Cancelled { message } => ControllerStep {
                message: Some(message.clone()),
                done: true,
            },
        }
    }
}

// ---------------------------------------------------------------------------
// C-ABI-compatible repr(C) packet headers and request descriptors
// ---------------------------------------------------------------------------

/// `#[repr(C)]` version=1 / size-tagged header for `Input`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputHeaderC {
    pub version: u32,
    pub size: u32,
    pub reserved: u32,
    pub op_id: u32,
}

/// `#[repr(C)]` version=1 / size-tagged header for `Event`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventHeaderC {
    pub version: u32,
    pub size: u32,
    pub reserved: u32,
    pub pad: u32,
}

/// `#[repr(C)]` version=1 / size-tagged claim request descriptor.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClaimRequestC {
    pub version: u32,
    pub size: u32,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
    pub reserved: u32,
    pub pad: u32,
}

impl ClaimRequestC {
    /// Constructs a V1 `ClaimRequestC` with zero reserved/padding fields.
    pub fn new(request_id: u64, effect_id: u64, document_revision: u64) -> Self {
        Self {
            version: SCHEMA_VERSION,
            size: size_of::<Self>() as u32,
            request_id,
            effect_id,
            document_revision,
            reserved: 0,
            pad: 0,
        }
    }
}

/// `#[repr(C)]` version=1 / size-tagged wire header for serialized `PacketV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PacketHeaderC {
    pub version: u32,
    pub size: u32,
    pub family_id: u32,
    pub op_id: u32,
    pub option_flags: u32,
    pub reserved: u32,
    pub input_count: u32,
    pub group_count: u32,
    pub member_count: u32,
    pub consume_count: u32,
    pub leftover_count: u32,
    pub skipped_non_curves: u32,
    pub total_vertex_count: u32,
    pub polycurve_segment_count: u32,
    pub not_joined_category_count: u32,
    pub reserved_tail: u32,
    pub session_id: u64,
    pub request_id: u64,
    pub effect_id: u64,
    pub document_revision: u64,
    pub document_tolerance: f64,
    pub payload_bytes: u64,
    pub document_id: [u8; 16],
}

/// `#[repr(C)]` version=1 / size-tagged operand record in wire packet.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputOperandRecordC {
    pub version: u32,
    pub size: u32,
    pub kind: u32,
    pub layer_id: u32,
    pub object_id: [u8; 16],
    pub revision: u64,
    pub reserved: u32,
    pub pad: u32,
}

/// `#[repr(C)]` version=1 / size-tagged result group record in wire packet.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResultGroupRecordC {
    pub version: u32,
    pub size: u32,
    pub result_kind: u32,
    pub output_layer: u32,
    pub closed: u32,
    pub member_offset: u32,
    pub member_count: u32,
    pub flattened_segment_count: u32,
    pub vertex_offset: u32,
    pub vertex_count: u32,
    pub polycurve_plan_offset: u32,
    pub polycurve_plan_count: u32,
    pub start: [f64; 3],
    pub end: [f64; 3],
}

/// `#[repr(C)]` version=1 / size-tagged chain member record in wire packet.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChainMemberRecordC {
    pub version: u32,
    pub size: u32,
    pub layer_id: u32,
    pub flags: u32,
    pub object_id: [u8; 16],
    pub revision: u64,
    pub reserved: u32,
    pub pad: u32,
}

/// `#[repr(C)]` version=1 / size-tagged PolyCurve segment plan entry in wire packet.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PolyCurvePlanEntryC {
    pub version: u32,
    pub size: u32,
    /// `1` = `MergedStraightRun`, `2` = `ExistingCurve`.
    pub entry_kind: u32,
    pub reverse: u32,
    pub member_index_or_offset: u32,
    pub member_count: u32,
    pub vertex_offset: u32,
    pub vertex_count: u32,
    pub flattened_segment_count: u32,
    pub reserved: u32,
    pub source_object_id: [u8; 16],
}

const MEMBER_FLAG_REVERSE: u32 = 1 << 0;
const MEMBER_FLAG_STRAIGHT_POLYLINE: u32 = 1 << 1;
const MEMBER_FLAGS_MASK: u32 = MEMBER_FLAG_REVERSE | MEMBER_FLAG_STRAIGHT_POLYLINE;

const PLAN_ENTRY_MERGED_STRAIGHT: u32 = 1;
const PLAN_ENTRY_EXISTING_CURVE: u32 = 2;

const PACKET_HEADER_WIRE_BYTES: usize = size_of::<PacketHeaderC>();
const INPUT_OPERAND_WIRE_BYTES: usize = size_of::<InputOperandRecordC>();
const RESULT_GROUP_WIRE_BYTES: usize = size_of::<ResultGroupRecordC>();
const CHAIN_MEMBER_WIRE_BYTES: usize = size_of::<ChainMemberRecordC>();
const POLYCURVE_PLAN_ENTRY_WIRE_BYTES: usize = size_of::<PolyCurvePlanEntryC>();

// ---------------------------------------------------------------------------
// Wire Serialization & Validation
// ---------------------------------------------------------------------------

fn write_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn write_u64(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn write_f64(buf: &mut Vec<u8>, v: f64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn read_u32(bytes: &[u8], offset: &mut usize) -> Result<u32, Error> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| make_error(ErrorCode::MalformedSize, "u32 offset overflow", false))?;
    let slice = bytes.get(*offset..end).ok_or_else(|| {
        make_error(
            ErrorCode::MalformedSize,
            "unexpected end of packet reading u32",
            false,
        )
    })?;
    let arr: [u8; 4] = slice
        .try_into()
        .map_err(|_| make_error(ErrorCode::MalformedSize, "u32 slice length mismatch", false))?;
    *offset = end;
    Ok(u32::from_le_bytes(arr))
}

fn read_u64(bytes: &[u8], offset: &mut usize) -> Result<u64, Error> {
    let end = offset
        .checked_add(8)
        .ok_or_else(|| make_error(ErrorCode::MalformedSize, "u64 offset overflow", false))?;
    let slice = bytes.get(*offset..end).ok_or_else(|| {
        make_error(
            ErrorCode::MalformedSize,
            "unexpected end of packet reading u64",
            false,
        )
    })?;
    let arr: [u8; 8] = slice
        .try_into()
        .map_err(|_| make_error(ErrorCode::MalformedSize, "u64 slice length mismatch", false))?;
    *offset = end;
    Ok(u64::from_le_bytes(arr))
}

fn read_f64(bytes: &[u8], offset: &mut usize) -> Result<f64, Error> {
    let end = offset
        .checked_add(8)
        .ok_or_else(|| make_error(ErrorCode::MalformedSize, "f64 offset overflow", false))?;
    let slice = bytes.get(*offset..end).ok_or_else(|| {
        make_error(
            ErrorCode::MalformedSize,
            "unexpected end of packet reading f64",
            false,
        )
    })?;
    let arr: [u8; 8] = slice
        .try_into()
        .map_err(|_| make_error(ErrorCode::MalformedSize, "f64 slice length mismatch", false))?;
    *offset = end;
    let val = f64::from_le_bytes(arr);
    if !val.is_finite() {
        return Err(make_error(
            ErrorCode::NonFiniteValue,
            "packet numeric value must be finite",
            false,
        ));
    }
    Ok(val)
}

fn read_id16(bytes: &[u8], offset: &mut usize) -> Result<[u8; 16], Error> {
    let end = offset
        .checked_add(16)
        .ok_or_else(|| make_error(ErrorCode::MalformedSize, "id16 offset overflow", false))?;
    let slice = bytes.get(*offset..end).ok_or_else(|| {
        make_error(
            ErrorCode::MalformedSize,
            "unexpected end of packet reading 16-byte ID",
            false,
        )
    })?;
    let arr: [u8; 16] = slice.try_into().map_err(|_| {
        make_error(
            ErrorCode::MalformedSize,
            "id16 slice length mismatch",
            false,
        )
    })?;
    *offset = end;
    Ok(arr)
}

fn read_point3(bytes: &[u8], offset: &mut usize) -> Result<Point3, Error> {
    Ok([
        read_f64(bytes, offset)?,
        read_f64(bytes, offset)?,
        read_f64(bytes, offset)?,
    ])
}

fn point_is_finite(p: Point3) -> bool {
    p.iter().all(|v| v.is_finite())
}

fn bound_text_utf8(mut text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

fn display_preview(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let body_cap = max_bytes.saturating_sub(3);
    let mut end = body_cap;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let prefix = text.get(..end).unwrap_or("");
    format!("{prefix}...")
}

fn validate_text(text: &str, label: &str) -> Result<(), Error> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(make_error(
            ErrorCode::LimitExceeded,
            format!("{label} exceeds MAX_TEXT_BYTES ({MAX_TEXT_BYTES})"),
            false,
        ));
    }
    if text.contains('\0') {
        return Err(make_error(
            ErrorCode::InvalidIdentity,
            format!("{label} must not contain NUL bytes"),
            false,
        ));
    }
    Ok(())
}

fn validate_frame(frame: &CPlaneFrame) -> Result<(), Error> {
    let ok = [frame.origin, frame.x_axis, frame.y_axis, frame.z_axis]
        .iter()
        .all(|p| point_is_finite(*p));
    if !ok {
        return Err(make_error(
            ErrorCode::NonFiniteValue,
            "CPlaneFrame contains non-finite coordinate",
            false,
        ));
    }
    Ok(())
}

fn ptr_ranges_overlap(a: *const u8, a_len: usize, b: *const u8, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_start = a as usize;
    let a_end = a_start.saturating_add(a_len);
    let b_start = b as usize;
    let b_end = b_start.saturating_add(b_len);
    a_start < b_end && b_start < a_end
}

fn validate_correlation(corr: &Correlation) -> Result<(), Error> {
    if corr.session_id == 0 || corr.request_id == 0 || corr.document_id == NIL_ID {
        return Err(make_error(
            ErrorCode::InvalidIdentity,
            "correlation requires nonzero session_id, nonzero request_id, and non-nil document_id",
            false,
        ));
    }
    Ok(())
}

fn validate_item_envelope(item: &CurveSelectionItem) -> Result<(), Error> {
    if item.object_id == NIL_ID {
        return Err(make_error(
            ErrorCode::InvalidIdentity,
            "selection item object_id must be non-nil",
            false,
        ));
    }
    validate_text(&item.display_name, "display_name")?;
    if item.component.is_some() {
        return Err(make_error(
            ErrorCode::UnsupportedInput,
            format!(
                "Join/JoinCopy operate on whole objects; sub-object component selection on '{}' is not supported",
                item.display_name
            ),
            false,
        ));
    }
    if let CurveJoinCapability::ExactCurve { shape } = &item.capability {
        shape.validate(&item.display_name)?;
    }
    Ok(())
}

fn validate_result_group(
    group: &JoinResultGroupV1,
    _doc_tol: f64,
    expected_rev: Option<u64>,
    seen_members: &mut BTreeSet<ObjectId>,
) -> Result<(), Error> {
    if group.members.len() < 2 {
        return Err(make_error(
            ErrorCode::NoJoinableChains,
            "each joined result group must contain at least 2 members",
            false,
        ));
    }
    if !point_is_finite(group.start) || !point_is_finite(group.end) {
        return Err(make_error(
            ErrorCode::NonFiniteValue,
            "result group endpoints must be finite",
            false,
        ));
    }
    let Some(first_member) = group.members.first() else {
        return Err(make_error(
            ErrorCode::NoJoinableChains,
            "result group missing first member",
            false,
        ));
    };
    if group.output_layer != first_member.layer_id {
        return Err(make_error(
            ErrorCode::InvalidIdentity,
            format!(
                "result group output_layer ({}) disagrees with first member layer ({})",
                group.output_layer, first_member.layer_id
            ),
            false,
        ));
    }
    for m in &group.members {
        if m.object_id == NIL_ID {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "chain member object_id must be non-nil",
                false,
            ));
        }
        if let Some(rev) = expected_rev {
            if m.revision != rev {
                return Err(make_error(
                    ErrorCode::StaleRevision,
                    "chain member revision disagrees with packet document_revision",
                    false,
                ));
            }
        }
        if !seen_members.insert(m.object_id) {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "duplicate chain member object_id across result groups",
                false,
            ));
        }
    }
    let all_straight = group.members.iter().all(|m| m.straight_polyline);
    match group.result_kind {
        ResultCurveKind::Polyline => {
            if !all_straight {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "Polyline result group contains a curved member",
                    false,
                ));
            }
            if group.flattened_segment_count != 1 {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "Polyline result group must have flattened_segment_count == 1",
                    false,
                ));
            }
            let Some(verts) = &group.planned_polyline_vertices else {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "Polyline result group missing planned_polyline_vertices",
                    false,
                ));
            };
            if verts.len() < 2 || verts.len() > MAX_VERTICES_PER_POLYLINE {
                return Err(make_error(
                    ErrorCode::LimitExceeded,
                    "Polyline result vertices count out of bounds",
                    false,
                ));
            }
            if !verts.iter().all(|v| point_is_finite(*v)) {
                return Err(make_error(
                    ErrorCode::NonFiniteValue,
                    "Polyline result contains non-finite vertex",
                    false,
                ));
            }
            if verts.first() != Some(&group.start) || verts.last() != Some(&group.end) {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "Polyline result endpoints disagree with planned_polyline_vertices",
                    false,
                ));
            }
            if !group.planned_polycurve_segments.is_empty() {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "Polyline result must not carry polycurve segments",
                    false,
                ));
            }
        }
        ResultCurveKind::PolyCurve => {
            if all_straight {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "PolyCurve result group has only straight members",
                    false,
                ));
            }
            if group.planned_polyline_vertices.is_some() {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "PolyCurve result must not carry top-level polyline vertices",
                    false,
                ));
            }
            if group.planned_polycurve_segments.is_empty() {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "PolyCurve result must carry at least one planned segment",
                    false,
                ));
            }
            let mut seg_sum = 0u32;
            let mut member_cursor = 0usize;
            for seg in &group.planned_polycurve_segments {
                match seg {
                    PolyCurveSegmentPlanV1::MergedStraightRun {
                        member_indices,
                        vertices,
                    } => {
                        if member_indices.len() < 2 || vertices.len() < 2 {
                            return Err(make_error(
                                ErrorCode::InvalidIdentity,
                                "MergedStraightRun requires >= 2 members and >= 2 vertices",
                                false,
                            ));
                        }
                        if vertices.len() > MAX_VERTICES_PER_POLYLINE {
                            return Err(make_error(
                                ErrorCode::LimitExceeded,
                                "MergedStraightRun vertices exceed MAX_VERTICES_PER_POLYLINE",
                                false,
                            ));
                        }
                        for &idx in member_indices {
                            if idx != member_cursor {
                                return Err(make_error(
                                    ErrorCode::InvalidIdentity,
                                    "MergedStraightRun member_indices must cover members contiguously in order",
                                    false,
                                ));
                            }
                            let Some(member) = group.members.get(idx) else {
                                return Err(make_error(
                                    ErrorCode::InvalidIdentity,
                                    "MergedStraightRun member_index out of bounds",
                                    false,
                                ));
                            };
                            if !member.straight_polyline {
                                return Err(make_error(
                                    ErrorCode::InvalidIdentity,
                                    "MergedStraightRun references a curved member",
                                    false,
                                ));
                            }
                            member_cursor = member_cursor.saturating_add(1);
                        }
                        if !vertices.iter().all(|v| point_is_finite(*v)) {
                            return Err(make_error(
                                ErrorCode::NonFiniteValue,
                                "MergedStraightRun contains non-finite vertex",
                                false,
                            ));
                        }
                        seg_sum = seg_sum.checked_add(1).ok_or_else(|| {
                            make_error(
                                ErrorCode::LimitExceeded,
                                "PolyCurve flattened_segment_count overflow",
                                false,
                            )
                        })?;
                    }
                    PolyCurveSegmentPlanV1::ExistingCurve {
                        member_index,
                        source_object_id,
                        reverse,
                        flattened_segment_count,
                    } => {
                        if *member_index != member_cursor {
                            return Err(make_error(
                                ErrorCode::InvalidIdentity,
                                "ExistingCurve member_index must cover next chain member in order",
                                false,
                            ));
                        }
                        let Some(member) = group.members.get(*member_index) else {
                            return Err(make_error(
                                ErrorCode::InvalidIdentity,
                                "ExistingCurve member_index out of bounds",
                                false,
                            ));
                        };
                        if member.object_id != *source_object_id || member.reverse != *reverse {
                            return Err(make_error(
                                ErrorCode::InvalidIdentity,
                                "ExistingCurve disagrees with ChainMemberV1 identity/reversal",
                                false,
                            ));
                        }
                        if *flattened_segment_count == 0 {
                            return Err(make_error(
                                ErrorCode::InvalidIdentity,
                                "ExistingCurve flattened_segment_count must be nonzero",
                                false,
                            ));
                        }
                        member_cursor = member_cursor.saturating_add(1);
                        seg_sum =
                            seg_sum
                                .checked_add(*flattened_segment_count)
                                .ok_or_else(|| {
                                    make_error(
                                        ErrorCode::LimitExceeded,
                                        "PolyCurve flattened_segment_count overflow",
                                        false,
                                    )
                                })?;
                    }
                }
            }
            if member_cursor != group.members.len() {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "PolyCurve plan entries do not cover every chain member in order",
                    false,
                ));
            }
            if seg_sum != group.flattened_segment_count {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "PolyCurve flattened_segment_count disagrees with segment plan sum",
                    false,
                ));
            }
        }
    }
    Ok(())
}

impl PacketV1 {
    /// Total vertices stored across polyline results and merged polycurve straight runs.
    pub fn total_vertex_count(&self) -> usize {
        let mut total = 0usize;
        for g in &self.result_groups {
            if let Some(verts) = &g.planned_polyline_vertices {
                total = total.saturating_add(verts.len());
            }
            for seg in &g.planned_polycurve_segments {
                if let PolyCurveSegmentPlanV1::MergedStraightRun { vertices, .. } = seg {
                    total = total.saturating_add(vertices.len());
                }
            }
        }
        total
    }

    /// Total number of `ChainMemberV1` entries across all result groups.
    pub fn total_member_count(&self) -> usize {
        self.result_groups.iter().map(|g| g.members.len()).sum()
    }

    /// Total number of `PolyCurveSegmentPlanV1` entries across all result groups.
    pub fn total_polycurve_plan_entries(&self) -> usize {
        self.result_groups
            .iter()
            .map(|g| g.planned_polycurve_segments.len())
            .sum()
    }

    /// Validates version, family/op/option invariants, bounds, finiteness, and
    /// identity coherence on this packet.
    pub fn validate(&self) -> Result<(), Error> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(make_error(
                ErrorCode::UnsupportedVersion,
                format!(
                    "unsupported PacketV1 schema_version {}; expected {}",
                    self.schema_version, SCHEMA_VERSION
                ),
                false,
            ));
        }
        if self.family_id != FAMILY_JOIN_CURVES_V1 {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                format!(
                    "unsupported family_id {}; expected {}",
                    self.family_id, FAMILY_JOIN_CURVES_V1
                ),
                false,
            ));
        }
        validate_correlation(&self.correlation)?;
        if self.effect_id == 0 {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "effect_id must be nonzero",
                false,
            ));
        }
        self.options.validate_for(self.operation)?;
        if self.history_intent != HistoryIntent::ExistingSingleRecordOnApply {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "claimable packet must specify ExistingSingleRecordOnApply",
                false,
            ));
        }
        if self.ordered_inputs.len() > MAX_RECORDS
            || self.result_groups.len() > MAX_RESULT_GROUPS
            || self.total_member_count() > MAX_RECORDS
            || self.total_polycurve_plan_entries() > self.total_member_count()
            || self.consume_ids.len() > MAX_RECORDS
            || self.leftover_curve_ids.len() > MAX_RECORDS
            || self.not_joined_categories.len() > MAX_NOT_JOINED_CATEGORIES
        {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "packet record count exceeds V1 limit",
                false,
            ));
        }
        if self.total_vertex_count() > MAX_TOTAL_VERTICES {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "packet vertex count exceeds MAX_TOTAL_VERTICES",
                false,
            ));
        }
        if self.result_groups.is_empty() {
            return Err(make_error(
                ErrorCode::NoJoinableChains,
                "packet must contain at least one joined result group",
                false,
            ));
        }
        if !self.options.skip_unjoinable_non_curves && self.skipped_non_curves != 0 {
            return Err(make_error(
                ErrorCode::NonCurveRejected,
                "skipped_non_curves must be zero when skip_unjoinable_non_curves is disabled",
                false,
            ));
        }

        let mut input_curves: BTreeMap<ObjectId, (u32, u64)> = BTreeMap::new();
        let mut seen_inputs = BTreeSet::new();
        let mut non_curve_count = 0usize;
        for op in &self.ordered_inputs {
            if op.object_id == NIL_ID {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "packet input operand object_id must be non-nil",
                    false,
                ));
            }
            if op.revision != self.correlation.document_revision {
                return Err(make_error(
                    ErrorCode::StaleRevision,
                    "packet operand revision disagrees with packet document_revision",
                    false,
                ));
            }
            if !seen_inputs.insert(op.object_id) {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "packet ordered_inputs contains duplicate object_id",
                    false,
                ));
            }
            if op.kind.is_surface_family() {
                return Err(make_error(
                    ErrorCode::UnsupportedInput,
                    "curve-only packet cannot contain surface/polysurface/solid operands",
                    false,
                ));
            }
            if op.kind == GeometryKind::Curve {
                input_curves.insert(op.object_id, (op.layer_id, op.revision));
            } else {
                if !self.options.skip_unjoinable_non_curves {
                    return Err(make_error(
                        ErrorCode::NonCurveRejected,
                        "packet contains non-curve operand while skip_unjoinable_non_curves is disabled",
                        false,
                    ));
                }
                non_curve_count = non_curve_count.saturating_add(1);
            }
        }
        if self.skipped_non_curves as usize != non_curve_count {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "packet skipped_non_curves disagrees with non-curve operand count",
                false,
            ));
        }

        let mut seen_members = BTreeSet::new();
        let mut expected_consume = Vec::new();
        for g in &self.result_groups {
            validate_result_group(
                g,
                self.options.document_tolerance,
                Some(self.correlation.document_revision),
                &mut seen_members,
            )?;
            for m in &g.members {
                let Some(&(layer_id, rev)) = input_curves.get(&m.object_id) else {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "chain member has no matching Curve operand in ordered_inputs",
                        false,
                    ));
                };
                if layer_id != m.layer_id || rev != m.revision {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "chain member disagrees with ordered_inputs layer or revision",
                        false,
                    ));
                }
                if !self.options.keep_inputs {
                    expected_consume.push(m.object_id);
                }
            }
        }
        if self.consume_ids != expected_consume {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "packet consume_ids disagrees with result_groups and keep_inputs",
                false,
            ));
        }

        let mut seen_leftovers = BTreeSet::new();
        for id in &self.leftover_curve_ids {
            if !input_curves.contains_key(id)
                || seen_members.contains(id)
                || !seen_leftovers.insert(*id)
            {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "packet leftover_curve_ids invalid or overlaps consumed members",
                    false,
                ));
            }
        }
        if seen_members.len().saturating_add(seen_leftovers.len()) != input_curves.len() {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "packet members + leftover_curve_ids do not partition input curves",
                false,
            ));
        }
        let mut expected_categories = BTreeSet::new();
        for op in &self.ordered_inputs {
            if op.kind != GeometryKind::Curve {
                if let Some(cat) = op.kind.refusal_category() {
                    expected_categories.insert(cat.to_string());
                }
            }
        }
        let expected_categories_vec: Vec<String> = expected_categories.into_iter().collect();
        for cat in &self.not_joined_categories {
            if cat.is_empty() {
                return Err(make_error(
                    ErrorCode::InvalidIdentity,
                    "not_joined_categories entry must be non-empty",
                    false,
                ));
            }
            validate_text(cat, "not_joined_category")?;
        }
        if self.not_joined_categories != expected_categories_vec {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "packet not_joined_categories disagrees with skipped operands",
                false,
            ));
        }
        Ok(())
    }

    /// Computes and validates the exact serialized wire byte length of this packet.
    pub fn encoded_size_bytes(&self) -> Result<usize, Error> {
        let member_count = self.total_member_count();
        let total_vertices = self.total_vertex_count();
        let plan_entry_count = self.total_polycurve_plan_entries();

        let mut cat_bytes = 0usize;
        for cat in &self.not_joined_categories {
            cat_bytes = cat_bytes
                .checked_add(4)
                .and_then(|s| s.checked_add(cat.len()))
                .ok_or_else(|| {
                    make_error(ErrorCode::LimitExceeded, "category byte overflow", false)
                })?;
        }

        let input_bytes = self
            .ordered_inputs
            .len()
            .checked_mul(INPUT_OPERAND_WIRE_BYTES);
        let group_bytes = self
            .result_groups
            .len()
            .checked_mul(RESULT_GROUP_WIRE_BYTES);
        let member_bytes = member_count.checked_mul(CHAIN_MEMBER_WIRE_BYTES);
        let plan_bytes = plan_entry_count.checked_mul(POLYCURVE_PLAN_ENTRY_WIRE_BYTES);
        let vert_bytes = total_vertices.checked_mul(24);
        let consume_bytes = self.consume_ids.len().checked_mul(16);
        let leftover_bytes = self.leftover_curve_ids.len().checked_mul(16);

        let total = Some(PACKET_HEADER_WIRE_BYTES)
            .and_then(|s| s.checked_add(input_bytes?))
            .and_then(|s| s.checked_add(group_bytes?))
            .and_then(|s| s.checked_add(member_bytes?))
            .and_then(|s| s.checked_add(plan_bytes?))
            .and_then(|s| s.checked_add(vert_bytes?))
            .and_then(|s| s.checked_add(consume_bytes?))
            .and_then(|s| s.checked_add(leftover_bytes?))
            .and_then(|s| s.checked_add(cat_bytes))
            .ok_or_else(|| make_error(ErrorCode::LimitExceeded, "packet size overflow", false))?;

        if total > MAX_PACKET_BYTES {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                format!("packet size {total} exceeds MAX_PACKET_BYTES ({MAX_PACKET_BYTES})"),
                false,
            ));
        }
        Ok(total)
    }

    /// Serializes this validated packet into canonical little-endian wire bytes.
    pub fn encode_bytes(&self) -> Result<Vec<u8>, Error> {
        self.validate()?;
        let member_count = self.total_member_count();
        let total_vertices = self.total_vertex_count();
        let plan_entry_count = self.total_polycurve_plan_entries();
        let total = self.encoded_size_bytes()?;

        let mut out = Vec::with_capacity(total);
        // PacketHeaderC
        write_u32(&mut out, SCHEMA_VERSION);
        write_u32(&mut out, PACKET_HEADER_WIRE_BYTES as u32);
        write_u32(&mut out, self.family_id);
        write_u32(&mut out, self.operation.op_discriminator());
        write_u32(&mut out, self.options.to_flags());
        write_u32(&mut out, 0); // reserved
        write_u32(&mut out, self.ordered_inputs.len() as u32);
        write_u32(&mut out, self.result_groups.len() as u32);
        write_u32(&mut out, member_count as u32);
        write_u32(&mut out, self.consume_ids.len() as u32);
        write_u32(&mut out, self.leftover_curve_ids.len() as u32);
        write_u32(&mut out, self.skipped_non_curves);
        write_u32(&mut out, total_vertices as u32);
        write_u32(&mut out, plan_entry_count as u32);
        write_u32(&mut out, self.not_joined_categories.len() as u32);
        write_u32(&mut out, 0); // reserved_tail
        write_u64(&mut out, self.correlation.session_id);
        write_u64(&mut out, self.correlation.request_id);
        write_u64(&mut out, self.effect_id);
        write_u64(&mut out, self.correlation.document_revision);
        write_f64(&mut out, self.options.document_tolerance);
        write_u64(&mut out, total as u64);
        out.extend_from_slice(&self.correlation.document_id);

        // InputOperandRecordC
        for op in &self.ordered_inputs {
            write_u32(&mut out, SCHEMA_VERSION);
            write_u32(&mut out, INPUT_OPERAND_WIRE_BYTES as u32);
            write_u32(&mut out, op.kind as u32);
            write_u32(&mut out, op.layer_id);
            out.extend_from_slice(&op.object_id);
            write_u64(&mut out, op.revision);
            write_u32(&mut out, 0);
            write_u32(&mut out, 0);
        }

        // ResultGroupRecordC
        let mut member_offset = 0u32;
        let mut vertex_offset = 0u32;
        let mut plan_offset = 0u32;
        let mut flat_vertices: Vec<Point3> = Vec::with_capacity(total_vertices);
        for g in &self.result_groups {
            let group_vertices_start = vertex_offset;
            let mut group_vertex_count = 0u32;
            if let Some(verts) = &g.planned_polyline_vertices {
                group_vertex_count = verts.len() as u32;
                flat_vertices.extend_from_slice(verts);
                vertex_offset = vertex_offset.saturating_add(group_vertex_count);
            }
            write_u32(&mut out, SCHEMA_VERSION);
            write_u32(&mut out, RESULT_GROUP_WIRE_BYTES as u32);
            write_u32(&mut out, g.result_kind as u32);
            write_u32(&mut out, g.output_layer);
            write_u32(&mut out, u32::from(g.closed));
            write_u32(&mut out, member_offset);
            write_u32(&mut out, g.members.len() as u32);
            write_u32(&mut out, g.flattened_segment_count);
            write_u32(&mut out, group_vertices_start);
            write_u32(&mut out, group_vertex_count);
            write_u32(&mut out, plan_offset);
            write_u32(&mut out, g.planned_polycurve_segments.len() as u32);
            for c in g.start {
                write_f64(&mut out, c);
            }
            for c in g.end {
                write_f64(&mut out, c);
            }
            member_offset = member_offset.saturating_add(g.members.len() as u32);
            plan_offset = plan_offset.saturating_add(g.planned_polycurve_segments.len() as u32);
        }

        // ChainMemberRecordC
        for g in &self.result_groups {
            for m in &g.members {
                let mut flags = 0u32;
                if m.reverse {
                    flags |= MEMBER_FLAG_REVERSE;
                }
                if m.straight_polyline {
                    flags |= MEMBER_FLAG_STRAIGHT_POLYLINE;
                }
                write_u32(&mut out, SCHEMA_VERSION);
                write_u32(&mut out, CHAIN_MEMBER_WIRE_BYTES as u32);
                write_u32(&mut out, m.layer_id);
                write_u32(&mut out, flags);
                out.extend_from_slice(&m.object_id);
                write_u64(&mut out, m.revision);
                write_u32(&mut out, 0);
                write_u32(&mut out, 0);
            }
        }

        // PolyCurvePlanEntryC (for MergedStraightRun segments, their vertices append to flat_vertices)
        for g in &self.result_groups {
            for seg in &g.planned_polycurve_segments {
                match seg {
                    PolyCurveSegmentPlanV1::MergedStraightRun {
                        member_indices,
                        vertices,
                    } => {
                        let first_idx = member_indices.first().copied().unwrap_or(0) as u32;
                        let run_vert_off = vertex_offset;
                        let run_vert_cnt = vertices.len() as u32;
                        flat_vertices.extend_from_slice(vertices);
                        vertex_offset = vertex_offset.saturating_add(run_vert_cnt);
                        write_u32(&mut out, SCHEMA_VERSION);
                        write_u32(&mut out, POLYCURVE_PLAN_ENTRY_WIRE_BYTES as u32);
                        write_u32(&mut out, PLAN_ENTRY_MERGED_STRAIGHT);
                        write_u32(&mut out, 0);
                        write_u32(&mut out, first_idx);
                        write_u32(&mut out, member_indices.len() as u32);
                        write_u32(&mut out, run_vert_off);
                        write_u32(&mut out, run_vert_cnt);
                        write_u32(&mut out, 1);
                        write_u32(&mut out, 0);
                        out.extend_from_slice(&NIL_ID);
                    }
                    PolyCurveSegmentPlanV1::ExistingCurve {
                        member_index,
                        source_object_id,
                        reverse,
                        flattened_segment_count,
                    } => {
                        write_u32(&mut out, SCHEMA_VERSION);
                        write_u32(&mut out, POLYCURVE_PLAN_ENTRY_WIRE_BYTES as u32);
                        write_u32(&mut out, PLAN_ENTRY_EXISTING_CURVE);
                        write_u32(&mut out, u32::from(*reverse));
                        write_u32(&mut out, *member_index as u32);
                        write_u32(&mut out, 1);
                        write_u32(&mut out, 0);
                        write_u32(&mut out, 0);
                        write_u32(&mut out, *flattened_segment_count);
                        write_u32(&mut out, 0);
                        out.extend_from_slice(source_object_id);
                    }
                }
            }
        }

        // Vertices
        for v in flat_vertices {
            for c in v {
                write_f64(&mut out, c);
            }
        }

        // Consume IDs & leftover IDs
        for id in &self.consume_ids {
            out.extend_from_slice(id);
        }
        for id in &self.leftover_curve_ids {
            out.extend_from_slice(id);
        }

        // Not-joined categories
        for cat in &self.not_joined_categories {
            write_u32(&mut out, cat.len() as u32);
            out.extend_from_slice(cat.as_bytes());
        }

        Ok(out)
    }

    /// Decodes and strictly validates wire packet bytes (version, struct sizes,
    /// reserved bits, bounds, finiteness, and identity consistency).
    pub fn decode_bytes(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < PACKET_HEADER_WIRE_BYTES {
            return Err(make_error(
                ErrorCode::MalformedSize,
                "packet shorter than PacketHeaderC",
                false,
            ));
        }
        if bytes.len() > MAX_PACKET_BYTES {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "packet exceeds MAX_PACKET_BYTES",
                false,
            ));
        }

        let mut off = 0usize;
        let version = read_u32(bytes, &mut off)?;
        if version != SCHEMA_VERSION {
            return Err(make_error(
                ErrorCode::UnsupportedVersion,
                format!("unsupported packet header version {version}"),
                false,
            ));
        }
        let header_size = read_u32(bytes, &mut off)?;
        if header_size as usize != PACKET_HEADER_WIRE_BYTES {
            return Err(make_error(
                ErrorCode::MalformedSize,
                format!(
                    "malformed PacketHeaderC size {header_size}; expected {PACKET_HEADER_WIRE_BYTES}"
                ),
                false,
            ));
        }
        let family_id = read_u32(bytes, &mut off)?;
        let op_raw = read_u32(bytes, &mut off)?;
        let option_flags = read_u32(bytes, &mut off)?;
        let reserved = read_u32(bytes, &mut off)?;
        let input_count = read_u32(bytes, &mut off)? as usize;
        let group_count = read_u32(bytes, &mut off)? as usize;
        let member_count = read_u32(bytes, &mut off)? as usize;
        let consume_count = read_u32(bytes, &mut off)? as usize;
        let leftover_count = read_u32(bytes, &mut off)? as usize;
        let skipped_non_curves = read_u32(bytes, &mut off)?;
        let total_vertex_count = read_u32(bytes, &mut off)? as usize;
        let polycurve_segment_count = read_u32(bytes, &mut off)? as usize;
        let not_joined_category_count = read_u32(bytes, &mut off)? as usize;
        let reserved_tail = read_u32(bytes, &mut off)?;
        let session_id = read_u64(bytes, &mut off)?;
        let request_id = read_u64(bytes, &mut off)?;
        let effect_id = read_u64(bytes, &mut off)?;
        let document_revision = read_u64(bytes, &mut off)?;
        let document_tolerance = read_f64(bytes, &mut off)?;
        let payload_bytes = read_u64(bytes, &mut off)?;
        let document_id = read_id16(bytes, &mut off)?;

        if reserved != 0 || reserved_tail != 0 {
            return Err(make_error(
                ErrorCode::NonZeroReserved,
                "packet header reserved bits must be zero",
                false,
            ));
        }
        if family_id != FAMILY_JOIN_CURVES_V1 {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "unknown family_id in packet header",
                false,
            ));
        }
        let operation = JoinOperation::from_raw(op_raw).ok_or_else(|| {
            make_error(
                ErrorCode::InvalidIdentity,
                "unknown op_id in packet header",
                false,
            )
        })?;
        let options =
            JoinOptions::from_flags(option_flags, document_tolerance).ok_or_else(|| {
                make_error(
                    ErrorCode::NonZeroReserved,
                    "reserved option flag bits must be zero",
                    false,
                )
            })?;
        options.validate_for(operation)?;

        if input_count > MAX_RECORDS
            || group_count == 0
            || group_count > MAX_RESULT_GROUPS
            || member_count > MAX_RECORDS
            || consume_count > MAX_RECORDS
            || leftover_count > MAX_RECORDS
            || total_vertex_count > MAX_TOTAL_VERTICES
            || polycurve_segment_count > member_count
            || not_joined_category_count > MAX_NOT_JOINED_CATEGORIES
        {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "packet header record count exceeds V1 limits",
                false,
            ));
        }
        if payload_bytes != bytes.len() as u64 {
            return Err(make_error(
                ErrorCode::MalformedSize,
                format!(
                    "packet payload_bytes {payload_bytes} != buffer len {}",
                    bytes.len()
                ),
                false,
            ));
        }
        let min_required_bytes = Some(PACKET_HEADER_WIRE_BYTES)
            .and_then(|s| s.checked_add(input_count.checked_mul(INPUT_OPERAND_WIRE_BYTES)?))
            .and_then(|s| s.checked_add(group_count.checked_mul(RESULT_GROUP_WIRE_BYTES)?))
            .and_then(|s| s.checked_add(member_count.checked_mul(CHAIN_MEMBER_WIRE_BYTES)?))
            .and_then(|s| {
                s.checked_add(polycurve_segment_count.checked_mul(POLYCURVE_PLAN_ENTRY_WIRE_BYTES)?)
            })
            .and_then(|s| s.checked_add(total_vertex_count.checked_mul(24)?))
            .and_then(|s| s.checked_add(consume_count.checked_mul(16)?))
            .and_then(|s| s.checked_add(leftover_count.checked_mul(16)?))
            .and_then(|s| s.checked_add(not_joined_category_count.checked_mul(4)?))
            .ok_or_else(|| {
                make_error(
                    ErrorCode::LimitExceeded,
                    "wire section size overflow",
                    false,
                )
            })?;
        if min_required_bytes > bytes.len() {
            return Err(make_error(
                ErrorCode::MalformedSize,
                "wire header counts exceed actual packet buffer length",
                false,
            ));
        }

        let mut ordered_inputs = Vec::with_capacity(input_count);
        for _ in 0..input_count {
            let rec_ver = read_u32(bytes, &mut off)?;
            if rec_ver != SCHEMA_VERSION {
                return Err(make_error(
                    ErrorCode::UnsupportedVersion,
                    "unsupported InputOperandRecordC version",
                    false,
                ));
            }
            let rec_size = read_u32(bytes, &mut off)?;
            if rec_size as usize != INPUT_OPERAND_WIRE_BYTES {
                return Err(make_error(
                    ErrorCode::MalformedSize,
                    "malformed InputOperandRecordC size",
                    false,
                ));
            }
            let kind_raw = read_u32(bytes, &mut off)?;
            let kind = GeometryKind::from_raw(kind_raw).ok_or_else(|| {
                make_error(
                    ErrorCode::InvalidIdentity,
                    "unknown geometry kind in operand record",
                    false,
                )
            })?;
            let layer_id = read_u32(bytes, &mut off)?;
            let object_id = read_id16(bytes, &mut off)?;
            let revision = read_u64(bytes, &mut off)?;
            let rec_reserved = read_u32(bytes, &mut off)?;
            let rec_pad = read_u32(bytes, &mut off)?;
            if rec_reserved != 0 || rec_pad != 0 {
                return Err(make_error(
                    ErrorCode::NonZeroReserved,
                    "operand record reserved bits must be zero",
                    false,
                ));
            }
            ordered_inputs.push(PacketInputOperand {
                object_id,
                revision,
                kind,
                layer_id,
            });
        }

        let mut raw_groups = Vec::with_capacity(group_count);
        let mut expected_member_off = 0u32;
        let mut expected_plan_off = 0u32;
        for _ in 0..group_count {
            let rec_ver = read_u32(bytes, &mut off)?;
            if rec_ver != SCHEMA_VERSION {
                return Err(make_error(
                    ErrorCode::UnsupportedVersion,
                    "unsupported ResultGroupRecordC version",
                    false,
                ));
            }
            let rec_size = read_u32(bytes, &mut off)?;
            if rec_size as usize != RESULT_GROUP_WIRE_BYTES {
                return Err(make_error(
                    ErrorCode::MalformedSize,
                    "malformed ResultGroupRecordC size",
                    false,
                ));
            }
            let result_kind = read_u32(bytes, &mut off)?;
            let output_layer = read_u32(bytes, &mut off)?;
            let closed = read_u32(bytes, &mut off)?;
            let member_offset = read_u32(bytes, &mut off)?;
            let m_count = read_u32(bytes, &mut off)?;
            let flattened_segment_count = read_u32(bytes, &mut off)?;
            let vertex_offset = read_u32(bytes, &mut off)?;
            let vertex_count = read_u32(bytes, &mut off)?;
            let polycurve_plan_offset = read_u32(bytes, &mut off)?;
            let polycurve_plan_count = read_u32(bytes, &mut off)?;
            let start = read_point3(bytes, &mut off)?;
            let end = read_point3(bytes, &mut off)?;
            if closed > 1 {
                return Err(make_error(
                    ErrorCode::NonZeroReserved,
                    "result group closed flag must be 0 or 1",
                    false,
                ));
            }
            if member_offset != expected_member_off || polycurve_plan_offset != expected_plan_off {
                return Err(make_error(
                    ErrorCode::MalformedSize,
                    "result group member or plan offset discontinuity",
                    false,
                ));
            }
            expected_member_off = expected_member_off.checked_add(m_count).ok_or_else(|| {
                make_error(ErrorCode::LimitExceeded, "member offset overflow", false)
            })?;
            expected_plan_off = expected_plan_off
                .checked_add(polycurve_plan_count)
                .ok_or_else(|| {
                    make_error(ErrorCode::LimitExceeded, "plan offset overflow", false)
                })?;
            raw_groups.push(ResultGroupRecordC {
                version: rec_ver,
                size: rec_size,
                result_kind,
                output_layer,
                closed,
                member_offset,
                member_count: m_count,
                flattened_segment_count,
                vertex_offset,
                vertex_count,
                polycurve_plan_offset,
                polycurve_plan_count,
                start,
                end,
            });
        }
        if expected_member_off as usize != member_count
            || expected_plan_off as usize != polycurve_segment_count
        {
            return Err(make_error(
                ErrorCode::MalformedSize,
                "header member/plan counts disagree with group records",
                false,
            ));
        }

        let mut raw_members = Vec::with_capacity(member_count);
        for _ in 0..member_count {
            let rec_ver = read_u32(bytes, &mut off)?;
            if rec_ver != SCHEMA_VERSION {
                return Err(make_error(
                    ErrorCode::UnsupportedVersion,
                    "unsupported ChainMemberRecordC version",
                    false,
                ));
            }
            let rec_size = read_u32(bytes, &mut off)?;
            if rec_size as usize != CHAIN_MEMBER_WIRE_BYTES {
                return Err(make_error(
                    ErrorCode::MalformedSize,
                    "malformed ChainMemberRecordC size",
                    false,
                ));
            }
            let layer_id = read_u32(bytes, &mut off)?;
            let flags = read_u32(bytes, &mut off)?;
            if (flags & !MEMBER_FLAGS_MASK) != 0 {
                return Err(make_error(
                    ErrorCode::NonZeroReserved,
                    "chain member reserved flags must be zero",
                    false,
                ));
            }
            let object_id = read_id16(bytes, &mut off)?;
            let revision = read_u64(bytes, &mut off)?;
            let rec_reserved = read_u32(bytes, &mut off)?;
            let rec_pad = read_u32(bytes, &mut off)?;
            if rec_reserved != 0 || rec_pad != 0 {
                return Err(make_error(
                    ErrorCode::NonZeroReserved,
                    "chain member reserved bits must be zero",
                    false,
                ));
            }
            raw_members.push(ChainMemberV1 {
                object_id,
                revision,
                layer_id,
                reverse: (flags & MEMBER_FLAG_REVERSE) != 0,
                straight_polyline: (flags & MEMBER_FLAG_STRAIGHT_POLYLINE) != 0,
            });
        }

        let mut raw_plan_entries = Vec::with_capacity(polycurve_segment_count);
        for _ in 0..polycurve_segment_count {
            let rec_ver = read_u32(bytes, &mut off)?;
            if rec_ver != SCHEMA_VERSION {
                return Err(make_error(
                    ErrorCode::UnsupportedVersion,
                    "unsupported PolyCurvePlanEntryC version",
                    false,
                ));
            }
            let rec_size = read_u32(bytes, &mut off)?;
            if rec_size as usize != POLYCURVE_PLAN_ENTRY_WIRE_BYTES {
                return Err(make_error(
                    ErrorCode::MalformedSize,
                    "malformed PolyCurvePlanEntryC size",
                    false,
                ));
            }
            let entry_kind = read_u32(bytes, &mut off)?;
            let reverse = read_u32(bytes, &mut off)?;
            let member_index_or_offset = read_u32(bytes, &mut off)?;
            let m_count = read_u32(bytes, &mut off)?;
            let vertex_offset = read_u32(bytes, &mut off)?;
            let vertex_count = read_u32(bytes, &mut off)?;
            let flattened_segment_count = read_u32(bytes, &mut off)?;
            let rec_reserved = read_u32(bytes, &mut off)?;
            let source_object_id = read_id16(bytes, &mut off)?;
            if rec_reserved != 0 || reverse > 1 {
                return Err(make_error(
                    ErrorCode::NonZeroReserved,
                    "polycurve plan entry reserved/reverse bits invalid",
                    false,
                ));
            }
            raw_plan_entries.push(PolyCurvePlanEntryC {
                version: rec_ver,
                size: rec_size,
                entry_kind,
                reverse,
                member_index_or_offset,
                member_count: m_count,
                vertex_offset,
                vertex_count,
                flattened_segment_count,
                reserved: 0,
                source_object_id,
            });
        }

        let mut flat_vertices = Vec::with_capacity(total_vertex_count);
        for _ in 0..total_vertex_count {
            flat_vertices.push(read_point3(bytes, &mut off)?);
        }

        let mut consume_ids = Vec::with_capacity(consume_count);
        for _ in 0..consume_count {
            consume_ids.push(read_id16(bytes, &mut off)?);
        }
        let mut leftover_curve_ids = Vec::with_capacity(leftover_count);
        for _ in 0..leftover_count {
            leftover_curve_ids.push(read_id16(bytes, &mut off)?);
        }

        let mut not_joined_categories = Vec::with_capacity(not_joined_category_count);
        for _ in 0..not_joined_category_count {
            let len = read_u32(bytes, &mut off)? as usize;
            if len == 0 || len > MAX_TEXT_BYTES {
                return Err(make_error(
                    ErrorCode::MalformedSize,
                    "category string length out of bounds",
                    false,
                ));
            }
            let end = off.checked_add(len).ok_or_else(|| {
                make_error(ErrorCode::MalformedSize, "category offset overflow", false)
            })?;
            let raw_cat = bytes.get(off..end).ok_or_else(|| {
                make_error(
                    ErrorCode::MalformedSize,
                    "unexpected end of packet reading category",
                    false,
                )
            })?;
            off = end;
            let text = std::str::from_utf8(raw_cat).map_err(|_| {
                make_error(
                    ErrorCode::InvalidIdentity,
                    "invalid UTF-8 in category",
                    false,
                )
            })?;
            validate_text(text, "not_joined_category")?;
            not_joined_categories.push(text.to_owned());
        }

        if off != bytes.len() {
            return Err(make_error(
                ErrorCode::MalformedSize,
                "trailing bytes after decoded packet payload",
                false,
            ));
        }

        // Pass 1: validate top-level Polyline vertex block offsets and collect group slices
        // (encoder emits all Polyline group vertices before any MergedStraightRun vertices).
        let mut expected_vertex_off = 0u32;
        struct GroupStage<'a> {
            result_kind: ResultCurveKind,
            output_layer: u32,
            closed: bool,
            start: Point3,
            end: Point3,
            flattened_segment_count: u32,
            members: Vec<ChainMemberV1>,
            planned_polyline_vertices: Option<Vec<Point3>>,
            plan_slice: &'a [PolyCurvePlanEntryC],
        }
        let mut staged_groups = Vec::with_capacity(raw_groups.len());
        for rg in &raw_groups {
            let result_kind = ResultCurveKind::from_raw(rg.result_kind).ok_or_else(|| {
                make_error(
                    ErrorCode::InvalidIdentity,
                    "unknown result_kind in group record",
                    false,
                )
            })?;
            let m_start = rg.member_offset as usize;
            let m_end = m_start
                .checked_add(rg.member_count as usize)
                .ok_or_else(|| {
                    make_error(ErrorCode::MalformedSize, "member slice overflow", false)
                })?;
            let members = raw_members
                .get(m_start..m_end)
                .ok_or_else(|| {
                    make_error(
                        ErrorCode::MalformedSize,
                        "group member slice out of bounds",
                        false,
                    )
                })?
                .to_vec();

            let planned_polyline_vertices = match result_kind {
                ResultCurveKind::Polyline => {
                    if rg.vertex_offset != expected_vertex_off {
                        return Err(make_error(
                            ErrorCode::MalformedSize,
                            "polyline vertex_offset is non-contiguous or overlapping",
                            false,
                        ));
                    }
                    expected_vertex_off = expected_vertex_off
                        .checked_add(rg.vertex_count)
                        .ok_or_else(|| {
                            make_error(ErrorCode::LimitExceeded, "vertex offset overflow", false)
                        })?;
                    let v_start = rg.vertex_offset as usize;
                    let v_end = v_start
                        .checked_add(rg.vertex_count as usize)
                        .ok_or_else(|| {
                            make_error(ErrorCode::MalformedSize, "vertex slice overflow", false)
                        })?;
                    let slice = flat_vertices.get(v_start..v_end).ok_or_else(|| {
                        make_error(
                            ErrorCode::MalformedSize,
                            "polyline vertex slice out of bounds",
                            false,
                        )
                    })?;
                    Some(slice.to_vec())
                }
                ResultCurveKind::PolyCurve => {
                    if rg.vertex_offset != 0 || rg.vertex_count != 0 {
                        return Err(make_error(
                            ErrorCode::MalformedSize,
                            "PolyCurve group must have vertex_offset == 0 and vertex_count == 0",
                            false,
                        ));
                    }
                    None
                }
            };

            let p_start = rg.polycurve_plan_offset as usize;
            let p_end = p_start
                .checked_add(rg.polycurve_plan_count as usize)
                .ok_or_else(|| {
                    make_error(ErrorCode::MalformedSize, "plan slice overflow", false)
                })?;
            let plan_slice = raw_plan_entries.get(p_start..p_end).ok_or_else(|| {
                make_error(
                    ErrorCode::MalformedSize,
                    "polycurve plan slice out of bounds",
                    false,
                )
            })?;

            staged_groups.push(GroupStage {
                result_kind,
                output_layer: rg.output_layer,
                closed: rg.closed != 0,
                start: rg.start,
                end: rg.end,
                flattened_segment_count: rg.flattened_segment_count,
                members,
                planned_polyline_vertices,
                plan_slice,
            });
        }

        // Pass 2: validate PolyCurve plan entries (sequential member coverage + canonical
        // unused fields + contiguous MergedStraightRun vertex offsets) before allocating.
        let mut result_groups = Vec::with_capacity(staged_groups.len());
        for sg in staged_groups {
            let mut planned_polycurve_segments = Vec::with_capacity(sg.plan_slice.len());
            let mut member_cursor = 0usize;
            for pe in sg.plan_slice {
                match pe.entry_kind {
                    PLAN_ENTRY_MERGED_STRAIGHT => {
                        if pe.reverse != 0
                            || pe.flattened_segment_count != 1
                            || pe.source_object_id != NIL_ID
                        {
                            return Err(make_error(
                                ErrorCode::NonZeroReserved,
                                "MergedStraightRun unused wire fields must be canonical",
                                false,
                            ));
                        }
                        let first = pe.member_index_or_offset as usize;
                        let count = pe.member_count as usize;
                        if first != member_cursor || count < 2 {
                            return Err(make_error(
                                ErrorCode::MalformedSize,
                                "merged run member range must advance sequentially with count >= 2",
                                false,
                            ));
                        }
                        let end_idx = first.checked_add(count).ok_or_else(|| {
                            make_error(ErrorCode::MalformedSize, "merged run overflow", false)
                        })?;
                        if end_idx > sg.members.len() {
                            return Err(make_error(
                                ErrorCode::MalformedSize,
                                "merged run member range out of bounds",
                                false,
                            ));
                        }
                        if pe.vertex_offset != expected_vertex_off || pe.vertex_count < 2 {
                            return Err(make_error(
                                ErrorCode::MalformedSize,
                                "merged run vertex_offset is non-contiguous or vertex_count < 2",
                                false,
                            ));
                        }
                        expected_vertex_off = expected_vertex_off
                            .checked_add(pe.vertex_count)
                            .ok_or_else(|| {
                                make_error(ErrorCode::LimitExceeded, "run vertex overflow", false)
                            })?;
                        let v_start = pe.vertex_offset as usize;
                        let v_end =
                            v_start
                                .checked_add(pe.vertex_count as usize)
                                .ok_or_else(|| {
                                    make_error(
                                        ErrorCode::MalformedSize,
                                        "run vertex overflow",
                                        false,
                                    )
                                })?;
                        let verts = flat_vertices.get(v_start..v_end).ok_or_else(|| {
                            make_error(
                                ErrorCode::MalformedSize,
                                "merged run vertex slice out of bounds",
                                false,
                            )
                        })?;
                        member_cursor = end_idx;
                        planned_polycurve_segments.push(
                            PolyCurveSegmentPlanV1::MergedStraightRun {
                                member_indices: (first..end_idx).collect(),
                                vertices: verts.to_vec(),
                            },
                        );
                    }
                    PLAN_ENTRY_EXISTING_CURVE => {
                        if pe.member_count != 1
                            || pe.vertex_offset != 0
                            || pe.vertex_count != 0
                            || pe.flattened_segment_count == 0
                        {
                            return Err(make_error(
                                ErrorCode::NonZeroReserved,
                                "ExistingCurve unused wire fields must be canonical",
                                false,
                            ));
                        }
                        let idx = pe.member_index_or_offset as usize;
                        if idx != member_cursor || idx >= sg.members.len() {
                            return Err(make_error(
                                ErrorCode::MalformedSize,
                                "ExistingCurve member_index out of order or out of bounds",
                                false,
                            ));
                        }
                        member_cursor = member_cursor.saturating_add(1);
                        planned_polycurve_segments.push(PolyCurveSegmentPlanV1::ExistingCurve {
                            member_index: idx,
                            source_object_id: pe.source_object_id,
                            reverse: pe.reverse != 0,
                            flattened_segment_count: pe.flattened_segment_count,
                        });
                    }
                    _ => {
                        return Err(make_error(
                            ErrorCode::InvalidIdentity,
                            "unknown polycurve plan entry kind",
                            false,
                        ));
                    }
                }
            }
            if sg.result_kind == ResultCurveKind::PolyCurve && member_cursor != sg.members.len() {
                return Err(make_error(
                    ErrorCode::MalformedSize,
                    "wire PolyCurve plan entries do not cover every member",
                    false,
                ));
            }

            result_groups.push(JoinResultGroupV1 {
                members: sg.members,
                result_kind: sg.result_kind,
                output_layer: sg.output_layer,
                closed: sg.closed,
                start: sg.start,
                end: sg.end,
                flattened_segment_count: sg.flattened_segment_count,
                planned_polyline_vertices: sg.planned_polyline_vertices,
                planned_polycurve_segments,
            });
        }
        if expected_vertex_off as usize != total_vertex_count {
            return Err(make_error(
                ErrorCode::MalformedSize,
                "wire vertices do not match contiguous group/run layout",
                false,
            ));
        }

        let packet = Self {
            schema_version: version,
            family_id,
            operation,
            options,
            correlation: Correlation {
                session_id,
                request_id,
                document_id,
                document_revision,
            },
            effect_id,
            ordered_inputs,
            result_groups,
            consume_ids,
            leftover_curve_ids,
            skipped_non_curves,
            not_joined_categories,
            history_intent: HistoryIntent::ExistingSingleRecordOnApply,
        };
        packet.validate()?;
        Ok(packet)
    }
}

// ---------------------------------------------------------------------------
// Safe wrapper over narwhal_pure_core::joinchain::joinchain_packed
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct SolvedMember {
    index: usize,
    reverse: bool,
}

#[derive(Clone, Debug)]
struct SolvedChain {
    members: Vec<SolvedMember>,
    closed: bool,
    start: Point3,
    end: Point3,
}

fn solve_chains_pure_core(
    starts: &[Point3],
    ends: &[Point3],
    tolerance: f64,
) -> Result<Vec<SolvedChain>, Error> {
    if starts.len() != ends.len() {
        return Err(make_error(
            ErrorCode::MalformedSize,
            "curve start/end counts disagree",
            false,
        ));
    }
    let n = starts.len();
    if n == 0 {
        return Ok(Vec::new());
    }
    if n > MAX_RECORDS || (n as i64) > PURE_CORE_MAX_SEGMENTS {
        return Err(make_error(
            ErrorCode::LimitExceeded,
            format!("curve count {n} exceeds native joinchain limit"),
            false,
        ));
    }
    if !tolerance.is_finite() || tolerance < 0.0 {
        return Err(make_error(
            ErrorCode::NonFiniteValue,
            "curve join tolerance must be finite and non-negative",
            false,
        ));
    }
    for p in starts.iter().chain(ends.iter()) {
        if !point_is_finite(*p) {
            return Err(make_error(
                ErrorCode::NonFiniteValue,
                "curve endpoints must be finite",
                false,
            ));
        }
    }

    let mut flat_starts = Vec::with_capacity(n * 3);
    for p in starts {
        flat_starts.extend_from_slice(p);
    }
    let mut flat_ends = Vec::with_capacity(n * 3);
    for p in ends {
        flat_ends.extend_from_slice(p);
    }

    let mut chain_off = vec![0i64; n];
    let mut chain_len = vec![0i64; n];
    let mut chain_closed = vec![0u8; n];
    let mut chain_sx = vec![0.0_f64; n];
    let mut chain_sy = vec![0.0_f64; n];
    let mut chain_sz = vec![0.0_f64; n];
    let mut chain_ex = vec![0.0_f64; n];
    let mut chain_ey = vec![0.0_f64; n];
    let mut chain_ez = vec![0.0_f64; n];
    let mut member_seg = vec![0i64; n];
    let mut member_rev = vec![0u8; n];
    let mut n_chains = 0i64;
    let mut n_members = 0i64;

    // SAFETY: `flat_starts` and `flat_ends` contain `3 * n` f64 elements, every
    // output buffer has capacity `n`, `out_n_chains`/`out_n_members` are valid
    // exclusive mutable references, and all buffers are disjoint.
    let rc = unsafe {
        joinchain_packed(
            n as i64,
            flat_starts.as_ptr(),
            flat_ends.as_ptr(),
            tolerance,
            chain_off.as_mut_ptr(),
            chain_len.as_mut_ptr(),
            chain_closed.as_mut_ptr(),
            chain_sx.as_mut_ptr(),
            chain_sy.as_mut_ptr(),
            chain_sz.as_mut_ptr(),
            chain_ex.as_mut_ptr(),
            chain_ey.as_mut_ptr(),
            chain_ez.as_mut_ptr(),
            member_seg.as_mut_ptr(),
            member_rev.as_mut_ptr(),
            &mut n_chains,
            &mut n_members,
        )
    };
    if rc != 0 {
        return Err(make_error(
            ErrorCode::NonFiniteValue,
            format!("native joinchain backend rejected input (code {rc})"),
            false,
        ));
    }

    let nc = usize::try_from(n_chains).map_err(|_| {
        make_error(
            ErrorCode::MalformedSize,
            "negative chain count from joinchain",
            false,
        )
    })?;
    let nm = usize::try_from(n_members).map_err(|_| {
        make_error(
            ErrorCode::MalformedSize,
            "negative member count from joinchain",
            false,
        )
    })?;
    if nc > n || nm != n {
        return Err(make_error(
            ErrorCode::MalformedSize,
            "joinchain output counts inconsistent with segment count",
            false,
        ));
    }

    let mut chains = Vec::with_capacity(nc);
    for i in 0..nc {
        let off = *chain_off.get(i).ok_or_else(|| {
            make_error(
                ErrorCode::MalformedSize,
                "chain_off index out of range",
                false,
            )
        })?;
        let len = *chain_len.get(i).ok_or_else(|| {
            make_error(
                ErrorCode::MalformedSize,
                "chain_len index out of range",
                false,
            )
        })?;
        let off_u = usize::try_from(off)
            .map_err(|_| make_error(ErrorCode::MalformedSize, "negative chain offset", false))?;
        let len_u = usize::try_from(len)
            .map_err(|_| make_error(ErrorCode::MalformedSize, "negative chain length", false))?;
        let end_u = off_u.checked_add(len_u).ok_or_else(|| {
            make_error(
                ErrorCode::LimitExceeded,
                "chain member range overflow",
                false,
            )
        })?;
        if end_u > nm {
            return Err(make_error(
                ErrorCode::MalformedSize,
                "chain member slice exceeds n_members",
                false,
            ));
        }
        let mut members = Vec::with_capacity(len_u);
        for j in off_u..end_u {
            let seg = *member_seg.get(j).ok_or_else(|| {
                make_error(
                    ErrorCode::MalformedSize,
                    "member_seg index out of range",
                    false,
                )
            })?;
            let rev = *member_rev.get(j).ok_or_else(|| {
                make_error(
                    ErrorCode::MalformedSize,
                    "member_rev index out of range",
                    false,
                )
            })?;
            let seg_u = usize::try_from(seg).map_err(|_| {
                make_error(ErrorCode::MalformedSize, "negative segment index", false)
            })?;
            if seg_u >= n {
                return Err(make_error(
                    ErrorCode::MalformedSize,
                    "segment index out of bounds",
                    false,
                ));
            }
            members.push(SolvedMember {
                index: seg_u,
                reverse: rev != 0,
            });
        }
        let closed = *chain_closed.get(i).ok_or_else(|| {
            make_error(
                ErrorCode::MalformedSize,
                "chain_closed index out of range",
                false,
            )
        })? != 0;
        let sx = *chain_sx.get(i).ok_or_else(|| {
            make_error(
                ErrorCode::MalformedSize,
                "chain_sx index out of range",
                false,
            )
        })?;
        let sy = *chain_sy.get(i).ok_or_else(|| {
            make_error(
                ErrorCode::MalformedSize,
                "chain_sy index out of range",
                false,
            )
        })?;
        let sz = *chain_sz.get(i).ok_or_else(|| {
            make_error(
                ErrorCode::MalformedSize,
                "chain_sz index out of range",
                false,
            )
        })?;
        let ex = *chain_ex.get(i).ok_or_else(|| {
            make_error(
                ErrorCode::MalformedSize,
                "chain_ex index out of range",
                false,
            )
        })?;
        let ey = *chain_ey.get(i).ok_or_else(|| {
            make_error(
                ErrorCode::MalformedSize,
                "chain_ey index out of range",
                false,
            )
        })?;
        let ez = *chain_ez.get(i).ok_or_else(|| {
            make_error(
                ErrorCode::MalformedSize,
                "chain_ez index out of range",
                false,
            )
        })?;
        chains.push(SolvedChain {
            members,
            closed,
            start: [sx, sy, sz],
            end: [ex, ey, ez],
        });
    }
    Ok(chains)
}

fn build_merged_polyline_vertices(
    runs: &[(&CurveShapeFacts, bool)],
    tolerance: f64,
) -> Result<Vec<Point3>, Error> {
    let mut verts: Vec<Point3> = Vec::new();
    for &(shape, reverse) in runs {
        let Some(mut run) = shape.straight_vertices() else {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "non-straight curve passed to polyline builder",
                false,
            ));
        };
        if reverse {
            run.reverse();
        }
        let skip_first = match (verts.last(), run.first()) {
            (Some(&prev), Some(&first)) => dist3(prev, first) <= tolerance,
            _ => false,
        };
        let iter = run.into_iter().skip(usize::from(skip_first));
        for pt in iter {
            if verts.len() >= MAX_VERTICES_PER_POLYLINE {
                return Err(make_error(
                    ErrorCode::LimitExceeded,
                    "merged polyline exceeds MAX_VERTICES_PER_POLYLINE",
                    false,
                ));
            }
            verts.push(pt);
        }
    }
    if verts.len() < 2 {
        return Err(make_error(
            ErrorCode::MalformedSize,
            "merged polyline collapsed to fewer than 2 vertices",
            false,
        ));
    }
    Ok(verts)
}

// ---------------------------------------------------------------------------
// Session State Machine
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickKind {
    StagedItem,
    TypedName,
}

#[derive(Clone, Debug, PartialEq)]
enum SessionPhase {
    Collecting {
        staged_items: Vec<CurveSelectionItem>,
        pending_typed_names: Vec<String>,
        pick_history: Vec<PickKind>,
    },
    AwaitClaim {
        packet: PacketV1,
        claimed: bool,
    },
    Closed,
}

/// Offline V1 native session for curve-only `Join` and `JoinCopy`.
///
/// Intentionally does not implement `Clone` so a pending claimable effect
/// cannot be duplicated across two session handles.
#[derive(Debug)]
pub struct Session {
    session_id: u64,
    document_id: DocumentId,
    observed_revision: u64,
    last_request_id: u64,
    next_effect_id: u64,
    retained_pick_loop: bool,
    operation: JoinOperation,
    options: JoinOptions,
    known_objects: Vec<CurveSelectionItem>,
    known_objects_revision: u64,
    phase: SessionPhase,
}

impl Session {
    /// Starts a new curve-only `Join` or `JoinCopy` session from a version=1 /
    /// size-tagged initial snapshot.
    pub fn begin(input: Input) -> Result<(Self, Step), Error> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(make_error(
                ErrorCode::UnsupportedVersion,
                format!(
                    "unsupported Input schema_version {}; expected {}",
                    input.schema_version, SCHEMA_VERSION
                ),
                false,
            ));
        }
        if input.struct_size as usize != size_of::<InputHeaderC>() {
            return Err(make_error(
                ErrorCode::MalformedSize,
                format!(
                    "malformed Input struct_size {}; expected {}",
                    input.struct_size,
                    size_of::<InputHeaderC>()
                ),
                false,
            ));
        }
        if input.reserved != 0 {
            return Err(make_error(
                ErrorCode::NonZeroReserved,
                "Input reserved bits must be zero",
                false,
            ));
        }
        validate_correlation(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(make_error(
                ErrorCode::OutOfOrderRequest,
                "Session::begin requires correlation.request_id == 1",
                false,
            ));
        }
        input.options.validate_for(input.operation)?;
        if let Some(frame) = &input.frame {
            validate_frame(frame)?;
        }
        let descriptor = input.operation.descriptor();
        if descriptor.validate().is_err() {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "invalid protocol descriptor",
                false,
            ));
        }
        if input.preselected.len() > MAX_RECORDS || input.known_objects.len() > MAX_RECORDS {
            return Err(make_error(
                ErrorCode::LimitExceeded,
                "selection or known_objects exceeds MAX_RECORDS",
                false,
            ));
        }
        for item in input.preselected.iter().chain(input.known_objects.iter()) {
            validate_item_envelope(item)?;
        }

        let mut session = Self {
            session_id: input.correlation.session_id,
            document_id: input.correlation.document_id,
            observed_revision: input.correlation.document_revision,
            last_request_id: input.correlation.request_id,
            next_effect_id: 1,
            retained_pick_loop: input.retained_pick_loop,
            operation: input.operation,
            options: input.options,
            known_objects: input.known_objects,
            known_objects_revision: input.correlation.document_revision,
            phase: SessionPhase::Collecting {
                staged_items: Vec::new(),
                pending_typed_names: Vec::new(),
                pick_history: Vec::new(),
            },
        };

        if input.preselected.is_empty() {
            let prompt = PROMPT_SELECT_OBJECTS.to_string();
            return Ok((
                session,
                Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: input.correlation,
                    history_intent: HistoryIntent::NoNewRecord,
                    actions: vec![ControllerAction::Prompt(prompt.clone())],
                    outcome: StepOutcome::AwaitInput {
                        prompt,
                        diagnostic: None,
                    },
                },
            ));
        }

        let step = session.preflight_and_build_packet(input.correlation, &input.preselected);
        Ok((session, step))
    }

    /// Returns true once the session has reached a terminal state.
    pub fn is_closed(&self) -> bool {
        matches!(self.phase, SessionPhase::Closed)
    }

    /// Returns the pending claimable packet if awaiting claim/acknowledgement.
    pub fn pending_packet(&self) -> Option<&PacketV1> {
        match &self.phase {
            SessionPhase::AwaitClaim { packet, .. } => Some(packet),
            _ => None,
        }
    }

    /// Returns true when the pending packet has already been claimed.
    pub fn is_claimed(&self) -> bool {
        matches!(self.phase, SessionPhase::AwaitClaim { claimed: true, .. })
    }

    /// Feeds one interactive input into the session. Any envelope/correlation
    /// refusal or `Busy` leaves session state untouched so retries succeed.
    pub fn feed(&mut self, event: Event) -> Result<Step, Error> {
        if event.schema_version != SCHEMA_VERSION {
            return Err(make_error(
                ErrorCode::UnsupportedVersion,
                format!(
                    "unsupported Event schema_version {}; expected {}",
                    event.schema_version, SCHEMA_VERSION
                ),
                false,
            ));
        }
        if event.struct_size as usize != size_of::<EventHeaderC>() {
            return Err(make_error(
                ErrorCode::MalformedSize,
                format!(
                    "malformed Event struct_size {}; expected {}",
                    event.struct_size,
                    size_of::<EventHeaderC>()
                ),
                false,
            ));
        }
        if event.reserved != 0 {
            return Err(make_error(
                ErrorCode::NonZeroReserved,
                "Event reserved bits must be zero",
                false,
            ));
        }
        validate_correlation(&event.correlation)?;
        if event.correlation.session_id != self.session_id
            || event.correlation.document_id != self.document_id
        {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "event session_id or document_id does not match active session",
                false,
            ));
        }
        if event.correlation.request_id == self.last_request_id {
            return Err(make_error(
                ErrorCode::DuplicateRequest,
                format!("duplicate request_id {}", event.correlation.request_id),
                false,
            ));
        }
        if event.correlation.request_id < self.last_request_id
            || event.correlation.request_id != self.last_request_id + 1
        {
            return Err(make_error(
                ErrorCode::OutOfOrderRequest,
                format!(
                    "out-of-order request_id {}; expected {}",
                    event.correlation.request_id,
                    self.last_request_id + 1
                ),
                false,
            ));
        }
        if event.correlation.document_revision < self.observed_revision {
            return Err(make_error(
                ErrorCode::StaleRevision,
                format!(
                    "stale document_revision {} < observed {}",
                    event.correlation.document_revision, self.observed_revision
                ),
                false,
            ));
        }

        match &self.phase {
            SessionPhase::Closed => {
                return Err(make_error(
                    ErrorCode::AlreadyComplete,
                    "session is already closed",
                    false,
                ));
            }
            SessionPhase::AwaitClaim { .. } => {
                return Err(make_error(
                    ErrorCode::Busy,
                    "cannot feed input while an effect packet is pending acknowledgement",
                    false,
                ));
            }
            SessionPhase::Collecting { .. } => {}
        }

        match event.value {
            EventValue::Point(p) => {
                if !point_is_finite(p) {
                    return Err(make_error(
                        ErrorCode::NonFiniteValue,
                        "point input contains non-finite coordinate",
                        false,
                    ));
                }
                Err(make_error(
                    ErrorCode::UnsupportedInput,
                    format!(
                        "{}: point pick is not valid at '{}'",
                        self.operation.command_name(),
                        PROMPT_SELECT_OBJECTS
                    ),
                    true,
                ))
            }
            EventValue::Cancel => {
                self.observed_revision = event.correlation.document_revision;
                self.last_request_id = event.correlation.request_id;
                self.phase = SessionPhase::Closed;
                let msg = format!("{} cancelled", self.operation.command_name());
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: event.correlation,
                    history_intent: HistoryIntent::NoNewRecord,
                    actions: vec![ControllerAction::Cancel {
                        message: msg.clone(),
                    }],
                    outcome: StepOutcome::Cancelled { message: msg },
                })
            }
            EventValue::UndoPick => {
                let (removed, remaining) = match &mut self.phase {
                    SessionPhase::Collecting {
                        staged_items,
                        pending_typed_names,
                        pick_history,
                    } => {
                        let removed = match pick_history.pop() {
                            Some(PickKind::TypedName) => pending_typed_names.pop().is_some(),
                            Some(PickKind::StagedItem) => staged_items.pop().is_some(),
                            None => false,
                        };
                        (
                            removed,
                            staged_items.len().saturating_add(pending_typed_names.len()),
                        )
                    }
                    _ => (false, 0),
                };
                self.observed_revision = event.correlation.document_revision;
                self.last_request_id = event.correlation.request_id;
                let diag = if !removed {
                    "Nothing to undo in current pick set".to_string()
                } else if remaining == 0 {
                    "Removed last pick".to_string()
                } else {
                    format!("Removed last pick ({remaining} remaining)")
                };
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: event.correlation,
                    history_intent: HistoryIntent::NoNewRecord,
                    actions: vec![
                        ControllerAction::Log(diag.clone()),
                        ControllerAction::Prompt(PROMPT_SELECT_OBJECTS.to_string()),
                    ],
                    outcome: StepOutcome::AwaitInput {
                        prompt: PROMPT_SELECT_OBJECTS.to_string(),
                        diagnostic: Some(diag),
                    },
                })
            }
            EventValue::RefreshKnownObjects(items) => {
                if items.len() > MAX_RECORDS {
                    return Err(make_error(
                        ErrorCode::LimitExceeded,
                        "known_objects exceeds MAX_RECORDS",
                        false,
                    ));
                }
                for item in &items {
                    validate_item_envelope(item)?;
                }
                self.known_objects = items;
                self.known_objects_revision = event.correlation.document_revision;
                self.observed_revision = event.correlation.document_revision;
                self.last_request_id = event.correlation.request_id;
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: event.correlation,
                    history_intent: HistoryIntent::NoNewRecord,
                    actions: vec![ControllerAction::Prompt(PROMPT_SELECT_OBJECTS.to_string())],
                    outcome: StepOutcome::AwaitInput {
                        prompt: PROMPT_SELECT_OBJECTS.to_string(),
                        diagnostic: None,
                    },
                })
            }
            EventValue::AddItems(items) => {
                if items.is_empty() {
                    return Err(make_error(
                        ErrorCode::InvalidIdentity,
                        "AddItems must contain at least one selection item",
                        true,
                    ));
                }
                let new_len = items.len();
                let (staged_len, pending_len) = match &self.phase {
                    SessionPhase::Collecting {
                        staged_items,
                        pending_typed_names,
                        ..
                    } => (staged_items.len(), pending_typed_names.len()),
                    _ => (0, 0),
                };
                if staged_len
                    .saturating_add(pending_len)
                    .saturating_add(new_len)
                    > MAX_RECORDS
                {
                    return Err(make_error(
                        ErrorCode::LimitExceeded,
                        "staged selection exceeds MAX_RECORDS",
                        false,
                    ));
                }
                for item in &items {
                    validate_item_envelope(item)?;
                }
                let last_label = items
                    .last()
                    .map(|i| display_preview(&i.display_name, 256))
                    .unwrap_or_default();
                if let SessionPhase::Collecting {
                    staged_items,
                    pick_history,
                    ..
                } = &mut self.phase
                {
                    let count = items.len();
                    staged_items.extend(items);
                    pick_history.extend(std::iter::repeat_n(PickKind::StagedItem, count));
                }
                self.observed_revision = event.correlation.document_revision;
                self.last_request_id = event.correlation.request_id;
                let total_so_far = staged_len
                    .saturating_add(new_len)
                    .saturating_add(pending_len);
                let diag = bound_text_utf8(
                    format!("{last_label} added ({total_so_far} so far) -- press Enter when done"),
                    MAX_TEXT_BYTES,
                );
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: event.correlation,
                    history_intent: HistoryIntent::NoNewRecord,
                    actions: vec![
                        ControllerAction::Log(diag.clone()),
                        ControllerAction::Prompt(PROMPT_SELECT_OBJECTS.to_string()),
                    ],
                    outcome: StepOutcome::AwaitInput {
                        prompt: PROMPT_SELECT_OBJECTS.to_string(),
                        diagnostic: Some(diag),
                    },
                })
            }
            EventValue::OptionAttempt(opt_text) => {
                validate_text(&opt_text, "option text")?;
                let opt_name = opt_text.split('=').next().unwrap_or(&opt_text).trim();
                Err(make_error(
                    ErrorCode::UnsupportedOption,
                    format!(
                        "{}: option '{}' is not implemented yet",
                        self.operation.command_name(),
                        opt_name
                    ),
                    true,
                ))
            }
            EventValue::Text(raw_text) => {
                validate_text(&raw_text, "input text")?;
                let trimmed = raw_text.trim();
                if trimmed.is_empty() {
                    self.confirm_collected(event.correlation)
                } else {
                    let (staged_len, pending_len) = match &self.phase {
                        SessionPhase::Collecting {
                            staged_items,
                            pending_typed_names,
                            ..
                        } => (staged_items.len(), pending_typed_names.len()),
                        _ => (0, 0),
                    };
                    if staged_len.saturating_add(pending_len) >= MAX_RECORDS {
                        return Err(make_error(
                            ErrorCode::LimitExceeded,
                            "staged selection exceeds MAX_RECORDS",
                            false,
                        ));
                    }
                    let owned = trimmed.to_string();
                    if let SessionPhase::Collecting {
                        pending_typed_names,
                        pick_history,
                        ..
                    } = &mut self.phase
                    {
                        pending_typed_names.push(owned);
                        pick_history.push(PickKind::TypedName);
                    }
                    self.observed_revision = event.correlation.document_revision;
                    self.last_request_id = event.correlation.request_id;
                    let total_so_far = staged_len.saturating_add(pending_len).saturating_add(1);
                    let label = display_preview(trimmed, 256);
                    let diag = bound_text_utf8(
                        format!("{label} added ({total_so_far} so far) -- press Enter when done"),
                        MAX_TEXT_BYTES,
                    );
                    Ok(Step {
                        schema_version: SCHEMA_VERSION,
                        correlation: event.correlation,
                        history_intent: HistoryIntent::NoNewRecord,
                        actions: vec![
                            ControllerAction::Log(diag.clone()),
                            ControllerAction::Prompt(PROMPT_SELECT_OBJECTS.to_string()),
                        ],
                        outcome: StepOutcome::AwaitInput {
                            prompt: PROMPT_SELECT_OBJECTS.to_string(),
                            diagnostic: Some(diag),
                        },
                    })
                }
            }
            EventValue::Enter | EventValue::ConfirmSelection => {
                self.confirm_collected(event.correlation)
            }
        }
    }

    fn refuse_step(
        &mut self,
        correlation: Correlation,
        code: ErrorCode,
        diagnostic: impl Into<String>,
    ) -> Step {
        self.phase = SessionPhase::Closed;
        let err = make_error(code, diagnostic, false);
        Step {
            schema_version: SCHEMA_VERSION,
            correlation,
            history_intent: HistoryIntent::NoNewRecord,
            actions: vec![ControllerAction::Refuse { error: err.clone() }],
            outcome: StepOutcome::Refused {
                error: err,
                terminal: true,
            },
        }
    }

    fn confirm_collected(&mut self, correlation: Correlation) -> Result<Step, Error> {
        self.observed_revision = correlation.document_revision;
        self.last_request_id = correlation.request_id;

        let (has_staged, has_pending) = match &self.phase {
            SessionPhase::Collecting {
                staged_items,
                pending_typed_names,
                ..
            } => (!staged_items.is_empty(), !pending_typed_names.is_empty()),
            _ => (false, false),
        };

        if !has_staged && !has_pending {
            self.phase = SessionPhase::Closed;
            let msg = format!("{} cancelled", self.operation.command_name());
            return Ok(Step {
                schema_version: SCHEMA_VERSION,
                correlation,
                history_intent: HistoryIntent::NoNewRecord,
                actions: vec![ControllerAction::Cancel {
                    message: msg.clone(),
                }],
                outcome: StepOutcome::Cancelled { message: msg },
            });
        }

        // MEASURED (`narwhal3d/commands.py::_feed_objects_multi_step`): when names
        // are typed, use the typed set; staged picks are used only when nothing
        // was typed.
        let selected: Vec<CurveSelectionItem> = if has_pending {
            let pending_names = match &mut self.phase {
                SessionPhase::Collecting {
                    pending_typed_names,
                    pick_history,
                    ..
                } => {
                    pick_history.retain(|k| *k != PickKind::TypedName);
                    std::mem::take(pending_typed_names)
                }
                _ => Vec::new(),
            };
            if !self.known_objects.is_empty()
                && self.known_objects_revision != correlation.document_revision
            {
                return Ok(self.refuse_step(
                    correlation,
                    ErrorCode::MissingOrStaleIdentity,
                    format!(
                        "{}: known_objects snapshot revision {} is stale for document revision {}",
                        self.operation.command_name(),
                        self.known_objects_revision,
                        correlation.document_revision
                    ),
                ));
            }
            let mut by_name: HashMap<String, Option<usize>> =
                HashMap::with_capacity(self.known_objects.len());
            for (idx, obj) in self.known_objects.iter().enumerate() {
                let key = obj.display_name.to_lowercase();
                by_name
                    .entry(key)
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some(idx));
            }
            let mut resolved_indices = Vec::with_capacity(pending_names.len());
            let mut seen_ids = BTreeSet::new();
            for name in &pending_names {
                let key = name.to_lowercase();
                match by_name.get(&key) {
                    None => {
                        let diag = bound_text_utf8(
                            format!(
                                "{}: object '{}' was not found in the active revision",
                                self.operation.command_name(),
                                display_preview(name, 256)
                            ),
                            MAX_TEXT_BYTES,
                        );
                        return Ok(Step {
                            schema_version: SCHEMA_VERSION,
                            correlation,
                            history_intent: HistoryIntent::NoNewRecord,
                            actions: vec![
                                ControllerAction::Log(diag.clone()),
                                ControllerAction::Prompt(PROMPT_SELECT_OBJECTS.to_string()),
                            ],
                            outcome: StepOutcome::AwaitInput {
                                prompt: PROMPT_SELECT_OBJECTS.to_string(),
                                diagnostic: Some(diag),
                            },
                        });
                    }
                    Some(None) => {
                        let msg = bound_text_utf8(
                            format!(
                                "{}: object name '{}' is ambiguous without stable ID",
                                self.operation.command_name(),
                                display_preview(name, 256)
                            ),
                            MAX_TEXT_BYTES,
                        );
                        return Ok(self.refuse_step(correlation, ErrorCode::InvalidIdentity, msg));
                    }
                    Some(Some(idx)) => {
                        let Some(found) = self.known_objects.get(*idx) else {
                            continue;
                        };
                        if !seen_ids.insert(found.object_id) {
                            let msg = bound_text_utf8(
                                format!(
                                    "{}: duplicate operand '{}' (object_id repeated)",
                                    self.operation.command_name(),
                                    display_preview(&found.display_name, 256)
                                ),
                                MAX_TEXT_BYTES,
                            );
                            return Ok(self.refuse_step(
                                correlation,
                                ErrorCode::InvalidIdentity,
                                msg,
                            ));
                        }
                        resolved_indices.push(*idx);
                    }
                }
            }
            let mut resolved = Vec::with_capacity(resolved_indices.len());
            for idx in resolved_indices {
                if let Some(found) = self.known_objects.get(idx) {
                    resolved.push(found.clone());
                }
            }
            resolved
        } else {
            match &mut self.phase {
                SessionPhase::Collecting {
                    staged_items,
                    pick_history,
                    ..
                } => {
                    pick_history.clear();
                    std::mem::take(staged_items)
                }
                _ => Vec::new(),
            }
        };

        Ok(self.preflight_and_build_packet(correlation, &selected))
    }

    fn preflight_and_build_packet(
        &mut self,
        correlation: Correlation,
        items: &[CurveSelectionItem],
    ) -> Step {
        let cmd_name = self.operation.command_name();
        let doc_tol = self.options.document_tolerance;
        let curve_tol = curve_join_tolerance(doc_tol);

        if items.len() > MAX_RECORDS {
            return self.refuse_step(
                correlation,
                ErrorCode::LimitExceeded,
                format!("{cmd_name}: selection exceeds MAX_RECORDS ({MAX_RECORDS})"),
            );
        }

        if items.len() < 2 {
            return self.refuse_step(
                correlation,
                ErrorCode::NotEnoughInputs,
                format!("{cmd_name}: select at least two objects to join"),
            );
        }

        let mut ordered_inputs = Vec::with_capacity(items.len());
        let mut seen_ids = BTreeSet::new();
        let mut curve_entries: Vec<(&CurveSelectionItem, &CurveShapeFacts, Point3, Point3)> =
            Vec::new();
        let mut not_joined_cats = BTreeSet::new();
        let mut skipped_non_curves: u32 = 0;

        for item in items {
            if item.missing || item.revision != correlation.document_revision {
                return self.refuse_step(
                    correlation,
                    ErrorCode::MissingOrStaleIdentity,
                    format!(
                        "{cmd_name}: '{}' has missing or stale identity (item rev {}, doc rev {})",
                        item.display_name, item.revision, correlation.document_revision
                    ),
                );
            }
            if !seen_ids.insert(item.object_id) {
                return self.refuse_step(
                    correlation,
                    ErrorCode::InvalidIdentity,
                    format!(
                        "{cmd_name}: duplicate operand '{}' (object_id repeated)",
                        item.display_name
                    ),
                );
            }
            if item.kind.is_surface_family() {
                return self.refuse_step(
                    correlation,
                    ErrorCode::UnsupportedInput,
                    format!(
                        "{cmd_name}: '{}' is a surface/polysurface/solid; surface and mixed-family joins are outside the curve-only V1 foundation",
                        item.display_name
                    ),
                );
            }

            ordered_inputs.push(PacketInputOperand {
                object_id: item.object_id,
                revision: item.revision,
                kind: item.kind,
                layer_id: item.layer_id,
            });

            if item.kind != GeometryKind::Curve {
                if !self.options.skip_unjoinable_non_curves {
                    return self.refuse_step(
                        correlation,
                        ErrorCode::NonCurveRejected,
                        format!("{cmd_name}: '{}' is not a curve", item.display_name),
                    );
                }
                if let Some(cat) = item.kind.refusal_category() {
                    not_joined_cats.insert(cat.to_string());
                }
                skipped_non_curves = skipped_non_curves.saturating_add(1);
                continue;
            }

            match &item.capability {
                CurveJoinCapability::MissingOrStale => {
                    return self.refuse_step(
                        correlation,
                        ErrorCode::MissingOrStaleIdentity,
                        format!(
                            "{cmd_name}: '{}' failed preflight due to missing or stale capability",
                            item.display_name
                        ),
                    );
                }
                CurveJoinCapability::DisplayProxyOnly => {
                    return self.refuse_step(
                        correlation,
                        ErrorCode::MissingExactCapability,
                        format!(
                            "{cmd_name}: '{}' lacks authoritative exact curve capability (display-proxy tessellation refused)",
                            item.display_name
                        ),
                    );
                }
                CurveJoinCapability::NotACurve => {
                    return self.refuse_step(
                        correlation,
                        ErrorCode::MissingExactCapability,
                        format!(
                            "{cmd_name}: '{}' is marked Curve without exact curve capability",
                            item.display_name
                        ),
                    );
                }
                CurveJoinCapability::ExactCurve { shape } => {
                    if let Err(err) = shape.validate(&item.display_name) {
                        return self.refuse_step(correlation, err.code, err.diagnostic);
                    }
                    let Some((start, end)) = shape.endpoints() else {
                        return self.refuse_step(
                            correlation,
                            ErrorCode::MalformedSize,
                            format!("{cmd_name}: '{}' has no endpoints", item.display_name),
                        );
                    };
                    curve_entries.push((item, shape, start, end));
                }
            }
        }

        let not_joined_categories: Vec<String> = not_joined_cats.into_iter().collect();
        if curve_entries.len() < 2 {
            if !not_joined_categories.is_empty() {
                return self.refuse_step(
                    correlation,
                    ErrorCode::UnsupportedInput,
                    format!(
                        "{cmd_name}: nothing can be joined here -- {} are not joined yet",
                        not_joined_categories.join(" and ")
                    ),
                );
            }
            return self.refuse_step(
                correlation,
                ErrorCode::NotEnoughInputs,
                format!("{cmd_name}: select at least two objects to join"),
            );
        }

        let starts: Vec<Point3> = curve_entries.iter().map(|e| e.2).collect();
        let ends: Vec<Point3> = curve_entries.iter().map(|e| e.3).collect();
        let solved = match solve_chains_pure_core(&starts, &ends, curve_tol) {
            Ok(c) => c,
            Err(err) => return self.refuse_step(correlation, err.code, err.diagnostic),
        };

        let mut result_groups = Vec::new();
        let mut leftover_curve_ids = Vec::new();
        let mut consume_ids = Vec::new();
        let mut total_vertices = 0usize;

        for chain in solved {
            if chain.members.len() < 2 {
                if let Some(m) = chain.members.first() {
                    if let Some((item, ..)) = curve_entries.get(m.index) {
                        leftover_curve_ids.push(item.object_id);
                    }
                }
                continue;
            }

            let mut members = Vec::with_capacity(chain.members.len());
            let mut straight_runs_all = true;
            let mut member_shapes: Vec<(&CurveShapeFacts, bool)> =
                Vec::with_capacity(chain.members.len());

            for m in &chain.members {
                let Some(&(item, shape, ..)) = curve_entries.get(m.index) else {
                    return self.refuse_step(
                        correlation,
                        ErrorCode::MalformedSize,
                        format!("{cmd_name}: solved member index out of bounds"),
                    );
                };
                let straight = shape.is_straight_polyline();
                if !straight {
                    straight_runs_all = false;
                }
                members.push(ChainMemberV1 {
                    object_id: item.object_id,
                    revision: item.revision,
                    layer_id: item.layer_id,
                    reverse: m.reverse,
                    straight_polyline: straight,
                });
                member_shapes.push((shape, m.reverse));
                if !self.options.keep_inputs {
                    consume_ids.push(item.object_id);
                }
            }

            let output_layer = members.first().map(|m| m.layer_id).unwrap_or(0);

            if straight_runs_all {
                let verts = match build_merged_polyline_vertices(&member_shapes, curve_tol) {
                    Ok(v) => v,
                    Err(err) => return self.refuse_step(correlation, err.code, err.diagnostic),
                };
                total_vertices = total_vertices.saturating_add(verts.len());
                if total_vertices > MAX_TOTAL_VERTICES {
                    return self.refuse_step(
                        correlation,
                        ErrorCode::LimitExceeded,
                        format!("{cmd_name}: result vertices exceed MAX_TOTAL_VERTICES"),
                    );
                }
                let start = verts.first().copied().unwrap_or(chain.start);
                let end = verts.last().copied().unwrap_or(chain.end);
                result_groups.push(JoinResultGroupV1 {
                    members,
                    result_kind: ResultCurveKind::Polyline,
                    output_layer,
                    closed: chain.closed,
                    start,
                    end,
                    flattened_segment_count: 1,
                    planned_polyline_vertices: Some(verts),
                    planned_polycurve_segments: Vec::new(),
                });
            } else {
                let mut polycurve_segs = Vec::new();
                let mut straight_run_indices: Vec<usize> = Vec::new();
                let mut straight_run_shapes: Vec<(&CurveShapeFacts, bool)> = Vec::new();
                let mut flattened_count = 0u32;

                let flush_straight = |indices: &mut Vec<usize>,
                                      shapes: &mut Vec<(&CurveShapeFacts, bool)>,
                                      out: &mut Vec<PolyCurveSegmentPlanV1>,
                                      flat_cnt: &mut u32,
                                      total_v: &mut usize|
                 -> Result<(), Error> {
                    if indices.is_empty() {
                        return Ok(());
                    }
                    if indices.len() >= 2 {
                        let verts = build_merged_polyline_vertices(shapes, curve_tol)?;
                        *total_v = total_v.saturating_add(verts.len());
                        if *total_v > MAX_TOTAL_VERTICES {
                            return Err(make_error(
                                ErrorCode::LimitExceeded,
                                "result vertices exceed MAX_TOTAL_VERTICES",
                                false,
                            ));
                        }
                        out.push(PolyCurveSegmentPlanV1::MergedStraightRun {
                            member_indices: std::mem::take(indices),
                            vertices: verts,
                        });
                        shapes.clear();
                        *flat_cnt = flat_cnt.checked_add(1).ok_or_else(|| {
                            make_error(
                                ErrorCode::LimitExceeded,
                                "PolyCurve flattened_segment_count overflow",
                                false,
                            )
                        })?;
                    } else {
                        for &idx in indices.iter() {
                            if let Some(m) = members.get(idx) {
                                let seg_cnt = member_shapes
                                    .get(idx)
                                    .map(|(s, _)| s.flattened_segment_count())
                                    .unwrap_or(1);
                                out.push(PolyCurveSegmentPlanV1::ExistingCurve {
                                    member_index: idx,
                                    source_object_id: m.object_id,
                                    reverse: m.reverse,
                                    flattened_segment_count: seg_cnt,
                                });
                                *flat_cnt = flat_cnt.checked_add(seg_cnt).ok_or_else(|| {
                                    make_error(
                                        ErrorCode::LimitExceeded,
                                        "PolyCurve flattened_segment_count overflow",
                                        false,
                                    )
                                })?;
                            }
                        }
                        indices.clear();
                        shapes.clear();
                    }
                    Ok(())
                };

                for (idx, (&(shape, rev), member)) in
                    member_shapes.iter().zip(members.iter()).enumerate()
                {
                    if member.straight_polyline {
                        straight_run_indices.push(idx);
                        straight_run_shapes.push((shape, rev));
                        continue;
                    }
                    if let Err(err) = flush_straight(
                        &mut straight_run_indices,
                        &mut straight_run_shapes,
                        &mut polycurve_segs,
                        &mut flattened_count,
                        &mut total_vertices,
                    ) {
                        return self.refuse_step(correlation, err.code, err.diagnostic);
                    }
                    let seg_cnt = shape.flattened_segment_count();
                    polycurve_segs.push(PolyCurveSegmentPlanV1::ExistingCurve {
                        member_index: idx,
                        source_object_id: member.object_id,
                        reverse: rev,
                        flattened_segment_count: seg_cnt,
                    });
                    flattened_count = match flattened_count.checked_add(seg_cnt) {
                        Some(v) => v,
                        None => {
                            return self.refuse_step(
                                correlation,
                                ErrorCode::LimitExceeded,
                                format!("{cmd_name}: flattened_segment_count overflow"),
                            );
                        }
                    };
                }
                if let Err(err) = flush_straight(
                    &mut straight_run_indices,
                    &mut straight_run_shapes,
                    &mut polycurve_segs,
                    &mut flattened_count,
                    &mut total_vertices,
                ) {
                    return self.refuse_step(correlation, err.code, err.diagnostic);
                }

                result_groups.push(JoinResultGroupV1 {
                    members,
                    result_kind: ResultCurveKind::PolyCurve,
                    output_layer,
                    closed: chain.closed,
                    start: chain.start,
                    end: chain.end,
                    flattened_segment_count: flattened_count,
                    planned_polyline_vertices: None,
                    planned_polycurve_segments: polycurve_segs,
                });
            }
        }

        if result_groups.is_empty() {
            return self.refuse_step(
                correlation,
                ErrorCode::NoJoinableChains,
                format!("{cmd_name}: those curves do not touch end-to-end (within {curve_tol})"),
            );
        }

        if result_groups.len() > MAX_RESULT_GROUPS {
            return self.refuse_step(
                correlation,
                ErrorCode::LimitExceeded,
                format!("{cmd_name}: result group count exceeds MAX_RESULT_GROUPS"),
            );
        }

        let effect_id = self.next_effect_id;
        self.next_effect_id = self.next_effect_id.saturating_add(1);
        let packet = PacketV1 {
            schema_version: SCHEMA_VERSION,
            family_id: FAMILY_JOIN_CURVES_V1,
            operation: self.operation,
            options: self.options,
            correlation,
            effect_id,
            ordered_inputs,
            result_groups,
            consume_ids,
            leftover_curve_ids,
            skipped_non_curves,
            not_joined_categories,
            history_intent: HistoryIntent::ExistingSingleRecordOnApply,
        };
        if let Err(err) = packet.validate() {
            return self.refuse_step(correlation, err.code, err.diagnostic);
        }
        if let Err(err) = packet.encoded_size_bytes() {
            return self.refuse_step(correlation, err.code, err.diagnostic);
        }

        self.phase = SessionPhase::AwaitClaim {
            packet: packet.clone(),
            claimed: false,
        };
        Step {
            schema_version: SCHEMA_VERSION,
            correlation,
            history_intent: HistoryIntent::ExistingSingleRecordOnApply,
            actions: vec![ControllerAction::EmitClaimablePacket {
                effect_id,
                request_id: correlation.request_id,
            }],
            outcome: StepOutcome::AwaitClaim { packet },
        }
    }

    /// Claims the pending packet exclusively for `{request_id, effect_id, document_revision}`.
    /// Refusals (duplicate claim, stale revision, mismatched ID, closed) leave state unchanged.
    pub fn claim(
        &mut self,
        request_id: u64,
        effect_id: u64,
        document_revision: u64,
    ) -> Result<PacketV1, Error> {
        let (packet, already_claimed) = match &self.phase {
            SessionPhase::AwaitClaim { packet, claimed } => (packet, *claimed),
            SessionPhase::Closed => {
                return Err(make_error(
                    ErrorCode::AlreadyComplete,
                    "cannot claim packet on a closed session",
                    false,
                ));
            }
            SessionPhase::Collecting { .. } => {
                return Err(make_error(
                    ErrorCode::StaleRevision,
                    "no pending packet to claim",
                    false,
                ));
            }
        };

        if effect_id == 0 || request_id == 0 {
            return Err(make_error(
                ErrorCode::InvalidIdentity,
                "claim requires nonzero request_id and effect_id",
                false,
            ));
        }
        if effect_id != packet.effect_id || request_id != packet.correlation.request_id {
            return Err(make_error(
                ErrorCode::StaleRevision,
                "claim request_id or effect_id does not match pending packet",
                false,
            ));
        }
        if already_claimed {
            return Err(make_error(
                ErrorCode::DuplicateClaim,
                "pending packet was already claimed",
                false,
            ));
        }
        if document_revision != packet.correlation.document_revision {
            return Err(make_error(
                ErrorCode::StaleRevision,
                format!(
                    "stale claim revision {} != packet revision {}",
                    document_revision, packet.correlation.document_revision
                ),
                false,
            ));
        }

        let out = packet.clone();
        self.phase = SessionPhase::AwaitClaim {
            packet: out.clone(),
            claimed: true,
        };
        Ok(out)
    }

    /// Serializes the pending (or claimed) packet into a caller-owned buffer with
    /// C-ABI-compatible pointer/capacity negotiation.
    ///
    /// On `AbiStatus::Capacity`, writes the required byte length to `*out_written`,
    /// writes zero bytes to `out_buf`, and never advances state, allocates a new
    /// effect ID, or consumes the pending packet.
    ///
    /// # Safety
    /// A null `out_written`, a null `out_buf` with `capacity > 0`, or an
    /// `out_written` storage range overlapping `out_buf[..capacity]` is checked
    /// and returns `AbiStatus::Malformed` before dereferencing. Non-null pointers
    /// must be valid, aligned, and disjoint, and `out_buf` must cover `capacity`
    /// writable bytes.
    pub unsafe fn serialize_packet_raw(
        &self,
        out_buf: *mut u8,
        capacity: usize,
        out_written: *mut usize,
    ) -> AbiStatus {
        if out_written.is_null() || (out_buf.is_null() && capacity != 0) {
            return AbiStatus::Malformed;
        }
        if ptr_ranges_overlap(
            out_written.cast::<u8>(),
            size_of::<usize>(),
            out_buf,
            capacity,
        ) {
            return AbiStatus::Malformed;
        }
        let Some(packet) = self.pending_packet() else {
            return if self.is_closed() {
                AbiStatus::Closed
            } else {
                AbiStatus::Stale
            };
        };
        let bytes = match packet.encode_bytes() {
            Ok(b) => b,
            Err(err) => return err.code.abi_status(),
        };
        out_written.write(bytes.len());
        if bytes.len() > capacity {
            return AbiStatus::Capacity;
        }
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, bytes.len());
        }
        AbiStatus::Ok
    }

    /// Claims and serializes the pending packet in a single C-ABI-compatible call.
    ///
    /// Capacity validation runs **before** marking the packet claimed, so an
    /// `AbiStatus::Capacity` retry with a larger buffer succeeds without hitting
    /// `AbiStatus::Duplicate` or advancing session state.
    ///
    /// # Safety
    /// A null `claim_req`, null `out_written`, null `out_buf` with
    /// `capacity > 0`, or an `out_written` storage range overlapping
    /// `out_buf[..capacity]` is checked and returns `AbiStatus::Malformed` before
    /// dereferencing. Non-null pointers must be valid, aligned, and disjoint,
    /// and `out_buf` must cover `capacity` writable bytes.
    pub unsafe fn claim_packet_raw(
        &mut self,
        claim_req: *const ClaimRequestC,
        out_buf: *mut u8,
        capacity: usize,
        out_written: *mut usize,
    ) -> AbiStatus {
        let Some(req) = claim_req.as_ref().copied() else {
            return AbiStatus::Malformed;
        };
        if req.size as usize != size_of::<ClaimRequestC>() {
            return AbiStatus::Malformed;
        }
        if req.version != SCHEMA_VERSION {
            return AbiStatus::VersionMismatch;
        }
        if req.reserved != 0 || req.pad != 0 {
            return AbiStatus::Malformed;
        }
        if out_written.is_null() || (out_buf.is_null() && capacity != 0) {
            return AbiStatus::Malformed;
        }
        if ptr_ranges_overlap(
            out_written.cast::<u8>(),
            size_of::<usize>(),
            out_buf,
            capacity,
        ) {
            return AbiStatus::Malformed;
        }

        let (packet, already_claimed) = match &self.phase {
            SessionPhase::AwaitClaim { packet, claimed } => (packet.clone(), *claimed),
            SessionPhase::Closed => return AbiStatus::Closed,
            SessionPhase::Collecting { .. } => return AbiStatus::Stale,
        };
        if req.request_id == 0 || req.effect_id == 0 {
            return AbiStatus::Malformed;
        }
        if req.effect_id != packet.effect_id || req.request_id != packet.correlation.request_id {
            return AbiStatus::Stale;
        }
        if already_claimed {
            return AbiStatus::Duplicate;
        }
        if req.document_revision != packet.correlation.document_revision {
            return AbiStatus::Stale;
        }

        let bytes = match packet.encode_bytes() {
            Ok(b) => b,
            Err(err) => return err.code.abi_status(),
        };
        out_written.write(bytes.len());
        if bytes.len() > capacity {
            return AbiStatus::Capacity;
        }
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, bytes.len());
        }
        self.phase = SessionPhase::AwaitClaim {
            packet,
            claimed: true,
        };
        AbiStatus::Ok
    }

    /// Acknowledges the pending packet after host execution (`Applied`, `Failed`, or `Cancelled`).
    pub fn acknowledge(
        &mut self,
        request_id: u64,
        effect_id: u64,
        outcome: AcknowledgeOutcome,
    ) -> Result<Step, Error> {
        let (packet, claimed) = match &self.phase {
            SessionPhase::AwaitClaim { packet, claimed } => (packet.clone(), *claimed),
            SessionPhase::Closed => {
                return Err(make_error(
                    ErrorCode::DuplicateAck,
                    "session already acknowledged or closed",
                    false,
                ));
            }
            SessionPhase::Collecting { .. } => {
                return Err(make_error(
                    ErrorCode::StaleRevision,
                    "no pending packet to acknowledge",
                    false,
                ));
            }
        };

        if effect_id != packet.effect_id || request_id != packet.correlation.request_id {
            return Err(make_error(
                ErrorCode::StaleRevision,
                "acknowledgement request_id or effect_id does not match pending packet",
                false,
            ));
        }

        match outcome {
            AcknowledgeOutcome::Applied {
                new_revision,
                created_object_ids,
                created_names,
                consumed_object_ids,
            } => {
                if !claimed {
                    return Err(make_error(
                        ErrorCode::InvalidAcknowledgement,
                        "Applied acknowledgement requires a prior successful claim",
                        true,
                    ));
                }
                if new_revision <= packet.correlation.document_revision {
                    return Err(make_error(
                        ErrorCode::InvalidAcknowledgement,
                        format!(
                            "Applied acknowledgement must advance document_revision past {}",
                            packet.correlation.document_revision
                        ),
                        false,
                    ));
                }
                if created_object_ids.len() != packet.result_groups.len()
                    || created_names.len() != packet.result_groups.len()
                {
                    return Err(make_error(
                        ErrorCode::InvalidAcknowledgement,
                        format!(
                            "Applied acknowledgement created count ({}/{}) must match result_groups ({})",
                            created_object_ids.len(),
                            created_names.len(),
                            packet.result_groups.len()
                        ),
                        false,
                    ));
                }
                if consumed_object_ids != packet.consume_ids {
                    return Err(make_error(
                        ErrorCode::InvalidAcknowledgement,
                        format!(
                            "Applied acknowledgement consumed_object_ids ({}) disagrees with packet consume_ids ({})",
                            consumed_object_ids.len(),
                            packet.consume_ids.len()
                        ),
                        false,
                    ));
                }
                let source_ids: BTreeSet<ObjectId> =
                    packet.ordered_inputs.iter().map(|i| i.object_id).collect();
                let mut seen_created = BTreeSet::new();
                for id in &created_object_ids {
                    if *id == NIL_ID || source_ids.contains(id) || !seen_created.insert(*id) {
                        return Err(make_error(
                            ErrorCode::InvalidAcknowledgement,
                            "created result object IDs must be non-nil, unique, and distinct from source inputs",
                            false,
                        ));
                    }
                }
                for name in &created_names {
                    if name.is_empty() {
                        return Err(make_error(
                            ErrorCode::InvalidAcknowledgement,
                            "created result display name must be non-empty",
                            false,
                        ));
                    }
                    validate_text(name, "created_name")?;
                }

                let joined_curves: usize =
                    packet.result_groups.iter().map(|g| g.members.len()).sum();
                let mut parts = Vec::with_capacity(packet.result_groups.len());
                for (g, display) in packet.result_groups.iter().zip(created_names.iter()) {
                    let detail = if g.closed { ", closed" } else { "" };
                    parts.push(format!("{display} ({} curves{detail})", g.members.len()));
                }
                let verb = if packet.options.keep_inputs {
                    "Joined copies of"
                } else {
                    "Joined"
                };
                let detailed_msg = {
                    let mut m = format!(
                        "{verb} {joined_curves} curves into {}: {}",
                        parts.len(),
                        parts.join("; ")
                    );
                    if !packet.not_joined_categories.is_empty() {
                        m.push_str(&format!(
                            ". Not joined: {} are not joined yet",
                            packet.not_joined_categories.join(" and ")
                        ));
                    }
                    m
                };
                let msg = if detailed_msg.len() <= MAX_TEXT_BYTES {
                    detailed_msg
                } else {
                    let mut compact = format!(
                        "{verb} {joined_curves} curves into {} result(s)",
                        parts.len()
                    );
                    if !packet.not_joined_categories.is_empty() {
                        compact.push_str(&format!(
                            ". Not joined: {} are not joined yet",
                            packet.not_joined_categories.join(" and ")
                        ));
                    }
                    bound_text_utf8(compact, MAX_TEXT_BYTES)
                };

                let ack_corr = Correlation {
                    document_revision: new_revision,
                    ..packet.correlation
                };
                let plan = PlanV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: ack_corr,
                    effect_id: packet.effect_id,
                    operation: packet.operation,
                    options: packet.options,
                    result_groups: packet.result_groups,
                    created_object_ids,
                    created_names,
                    consume_ids: packet.consume_ids,
                    leftover_curve_ids: packet.leftover_curve_ids,
                    skipped_non_curves: packet.skipped_non_curves,
                    not_joined_categories: packet.not_joined_categories,
                    history_intent: HistoryIntent::ExistingSingleRecordOnApply,
                    message: msg.clone(),
                };
                plan.validate()?;

                self.observed_revision = new_revision;
                if self.retained_pick_loop {
                    self.phase = SessionPhase::Collecting {
                        staged_items: Vec::new(),
                        pending_typed_names: Vec::new(),
                        pick_history: Vec::new(),
                    };
                    let prompt = PROMPT_SELECT_OBJECTS.to_string();
                    return Ok(Step {
                        schema_version: SCHEMA_VERSION,
                        correlation: ack_corr,
                        history_intent: HistoryIntent::ExistingSingleRecordOnApply,
                        actions: vec![
                            ControllerAction::Log(msg),
                            ControllerAction::Prompt(prompt.clone()),
                        ],
                        outcome: StepOutcome::ContinuePickLoop { plan, prompt },
                    });
                }

                self.phase = SessionPhase::Closed;
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: ack_corr,
                    history_intent: HistoryIntent::ExistingSingleRecordOnApply,
                    actions: vec![ControllerAction::Finish {
                        message: msg,
                        changed: true,
                    }],
                    outcome: StepOutcome::Done { plan },
                })
            }
            AcknowledgeOutcome::Failed { revision, reason } => {
                if revision != packet.correlation.document_revision {
                    return Err(make_error(
                        ErrorCode::InvalidAcknowledgement,
                        "Failed acknowledgement must preserve base document_revision",
                        false,
                    ));
                }
                validate_text(&reason, "failure reason")?;
                self.phase = SessionPhase::Closed;
                let diagnostic = if reason.is_empty() {
                    format!(
                        "{}: publication failed; inputs kept",
                        packet.operation.command_name()
                    )
                } else {
                    format!(
                        "{}: publication failed ({reason}); inputs kept",
                        packet.operation.command_name()
                    )
                };
                let err = make_error(ErrorCode::HostFailed, diagnostic, false);
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: packet.correlation,
                    history_intent: HistoryIntent::NoNewRecord,
                    actions: vec![ControllerAction::Refuse { error: err.clone() }],
                    outcome: StepOutcome::Refused {
                        error: err,
                        terminal: true,
                    },
                })
            }
            AcknowledgeOutcome::Cancelled { revision } => {
                if revision != packet.correlation.document_revision {
                    return Err(make_error(
                        ErrorCode::InvalidAcknowledgement,
                        "Cancelled acknowledgement must preserve base document_revision",
                        false,
                    ));
                }
                self.phase = SessionPhase::Closed;
                let msg = format!("{} cancelled", packet.operation.command_name());
                Ok(Step {
                    schema_version: SCHEMA_VERSION,
                    correlation: packet.correlation,
                    history_intent: HistoryIntent::NoNewRecord,
                    actions: vec![ControllerAction::Cancel {
                        message: msg.clone(),
                    }],
                    outcome: StepOutcome::Cancelled { message: msg },
                })
            }
        }
    }
}
