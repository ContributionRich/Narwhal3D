//! Offline V1 `CageEdit` controller-switch, captive, and recipe admission (#732).
//!
//! Public source authority:
//! - `narwhal3d/surface_commands.py` (`CageEditCmd._sync_options`, `on_mode`,
//!   `active_modes`, `execute`, `LIMITATION`)
//! - `narwhal3d/cage.py` (`captive_points`, `_validate_captives`,
//!   `_build_cage_from_frame`, `binding_of`)
//! - `native/pure_core/src/cage.rs` (`Cage::new`, `Cage::from_line`,
//!   `Cage::from_rectangle`, `Cage::from_box`)
//!
//! Compatibility choices not documented by the reference CAD application are
//! marked `OURS:`.
//!
//! # Honest Activation Boundary
//!
//! This module is an **offline Rust library foundation** under
//! [`v1`] (`other_commands::cage_session::v1`). It does not allocate a
//! production `CommandId`, register a catalog/C ABI export, mutate any
//! document, or retire Python dispatch. Runtime activation and Python
//! retirement remain deferred pending separately qualified host integration.

/// Version 1 offline Rust contract for `CageEdit` (`CageEditSurface`).
///
/// # State Machine
///
/// 1. [`Session::begin`] validates the complete initial snapshot (schema
///    version, non-nil correlation identity, `request_id == 1`, V1 resource
///    bounds, finite CPlane/operands, active-axis parameter ranges, and any
///    preselected captives).
/// 2. If captives are empty, the session awaits [`ParsedInputV1::CaptiveSelection`]
///    at `"Select captive objects:"`.
/// 3. Once valid untrimmed exact-surface captives are held:
///    - `BoundingBox` immediately issues [`FamilyServiceRequestV1::ResolveCageAdmission`].
///    - `Line` prompts `"Start of line:"` then `"End of line:"`.
///    - `Rectangle` prompts `"First corner of rectangle:"` then `"Other corner of rectangle:"`.
///    - `Box` prompts `"First corner of base:"`, `"Other corner of base:"`, then `"Height:"`.
/// 4. Switching [`ParsedInputV1::ControllerMode`] clears all controller-local
///    answers (`controller_points` and `box_height`), filters active parameter
///    options to the new controller's axes (`X` for `Line`, `X/Y` for
///    `Rectangle`, `X/Y/Z` for `Box`/`BoundingBox`), and restarts controller
///    picks (or enters `ResolveCageAdmission` for `BoundingBox` if captives
///    are already held).
/// 5. Only an exactly matching [`ServiceReplyV1`] with `recipe_valid == true`
///    and valid `Cage` frame emits [`StepOutcomeV1::Ready`] with an immutable
///    [`PlanV1`] (`FamilyPlanV1::CageBinding`, `consume_ids = []`).
pub mod v1 {
    use crate::protocol::{Descriptor, OptionKind, OptionSpec, StepKind, Value};
    use narwhal_pure_core::cage::Cage;
    use std::collections::BTreeSet;

    /// Required V1 schema version for all inputs, events, service messages,
    /// steps, plans, and errors.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum total
    /// records across nested operand/component/captive/result/action lists.
    pub const MAX_RECORDS_V1: usize = 65_536;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum planned
    /// output instances emitted by a single [`PlanV1`].
    pub const MAX_OUTPUT_INSTANCES_V1: usize = 65_536;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum UTF-8 byte
    /// length for any single text field.
    pub const MAX_TEXT_BYTES_V1: usize = 16_384;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum aggregate
    /// text/blob/token/rest/recipe payload bytes across a single envelope.
    pub const MAX_PAYLOAD_BYTES_V1: usize = 33_554_432;

    /// OURS implementation limit from `CageEditCmd.execute` / `pure_core::cage`:
    /// minimum cage point count on an active axis.
    pub const MIN_CAGE_POINT_COUNT: u32 = 2;

    /// OURS implementation limit from `CageEditCmd.execute` / `pure_core::cage`:
    /// maximum cage point count on an active axis.
    pub const MAX_CAGE_POINT_COUNT: u32 = 64;

    /// OURS implementation limit from `CageEditCmd.execute` / `pure_core::cage`:
    /// minimum cage degree on an active axis.
    pub const MIN_CAGE_DEGREE: u32 = 1;

    /// OURS implementation limit from `CageEditCmd.execute` / `pure_core::cage`:
    /// maximum cage degree on an active axis.
    pub const MAX_CAGE_DEGREE: u32 = 63;

    /// MEASURED default counts from `CageEditCmd.options`.
    pub const DEFAULT_CAGE_COUNTS: [u32; 3] = [4, 4, 4];

    /// MEASURED default degrees from `CageEditCmd.options`.
    pub const DEFAULT_CAGE_DEGREES: [u32; 3] = [3, 3, 3];

    /// MEASURED prompt for captive selection (`CageEditCmd.steps[0]`).
    pub const PROMPT_SELECT_CAPTIVES: &str = "Select captive objects:";

    /// OURS: why an option the app's CageEdit handles is refused here: this offline
    /// session only admits the structure-preserving route.
    pub const OFFLINE_NOTICE: &str =
        "this offline session admits the structure-preserving route only; the app's CageEdit command handles it";

    const FRAME_TOLERANCE: f64 = 1e-12;
    const NIL_ID: [u8; 16] = [0u8; 16];

    /// Three-dimensional point `[x, y, z]`.
    pub type Point3 = [f64; 3];

    /// Non-nil 16-byte object identifier.
    pub type ObjectIdV1 = [u8; 16];

    /// Non-nil 16-byte group identifier.
    pub type GroupIdV1 = [u8; 16];

    /// Non-nil 16-byte layer identifier.
    pub type LayerIdV1 = [u8; 16];

    /// Session-local request correlation envelope.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Sub-object component kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Sub-object component reference.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Immutable operand reference preserving stable object ID and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Captured construction-plane frame facts.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    impl CPlaneFrameV1 {
        /// Default World Top construction plane.
        pub const WORLD_TOP: Self = Self {
            origin: [0.0; 3],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };

        /// Axis triples `[x_axis, y_axis, z_axis]` in `pure_core::cage` order.
        pub const fn axes_3x3(self) -> [[f64; 3]; 3] {
            [self.x_axis, self.y_axis, self.z_axis]
        }
    }

    /// Geometry kind carried by an [`ExactRefV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum GeometryKindV1 {
        Surface,
        Polysurface,
        Solid,
        Curve,
    }

    /// Authority backing an [`ExactRefV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExactAuthorityV1 {
        OcctMasterWithRecipe,
        ExactNurbsWithRecipe,
        ExactPlanarWithRecipe,
    }

    /// Owned bounded exact-service reference plus typed capability facts.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
    }

    /// Cage-edit operation scope. Curve-edit execution is excluded in V1.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum CageOperationV1 {
        CageEditSurface,
    }

    impl CageOperationV1 {
        /// Canonical command name (`CageEditCmd.name`).
        pub const fn command_name(self) -> &'static str {
            "CageEdit"
        }

        /// Builds a `protocol::Descriptor` for the initial captive selection
        /// and declared options (`BoundingBox`, `Line`, `Rectangle`, `Box`,
        /// `PointCount{X,Y,Z}`, `Degree{X,Y,Z}`).
        pub fn descriptor(self) -> Descriptor {
            let mut options = vec![
                OptionSpec {
                    name: "BoundingBox".to_string(),
                    kind: OptionKind::Mode,
                    default: None,
                },
                OptionSpec {
                    name: "Line".to_string(),
                    kind: OptionKind::Mode,
                    default: None,
                },
                OptionSpec {
                    name: "Rectangle".to_string(),
                    kind: OptionKind::Mode,
                    default: None,
                },
                OptionSpec {
                    name: "Box".to_string(),
                    kind: OptionKind::Mode,
                    default: None,
                },
            ];
            for name in ["PointCountX", "PointCountY", "PointCountZ"] {
                options.push(OptionSpec {
                    name: name.to_string(),
                    kind: OptionKind::NumberValue,
                    default: Some(Value::Number(4.0)),
                });
            }
            for name in ["DegreeX", "DegreeY", "DegreeZ"] {
                options.push(OptionSpec {
                    name: name.to_string(),
                    kind: OptionKind::NumberValue,
                    default: Some(Value::Number(3.0)),
                });
            }
            Descriptor {
                name: self.command_name().to_string(),
                steps: vec![(PROMPT_SELECT_CAPTIVES.to_string(), StepKind::Objects)],
                variable_points: false,
                options,
                preselect_names: 1,
                cancel_on_empty_set: true,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }
        }
    }

    /// Coordinate axis for controller parameters.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum AxisV1 {
        X,
        Y,
        Z,
    }

    impl AxisV1 {
        /// Zero-based index into `[x, y, z]` arrays.
        pub const fn index(self) -> usize {
            match self {
                Self::X => 0,
                Self::Y => 1,
                Self::Z => 2,
            }
        }

        /// Canonical suffix (`"X"`, `"Y"`, `"Z"`).
        pub const fn suffix(self) -> &'static str {
            match self {
                Self::X => "X",
                Self::Y => "Y",
                Self::Z => "Z",
            }
        }
    }

    /// Controller shape mode (`CageEditCmd._CONTROLLER_STEPS`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ControllerModeV1 {
        BoundingBox,
        Line,
        Rectangle,
        Box,
    }

    impl ControllerModeV1 {
        /// Active parameter axes (`CageEditCmd._CONTROLLER_AXES`).
        pub const fn active_axes(self) -> &'static [AxisV1] {
            match self {
                Self::Line => &[AxisV1::X],
                Self::Rectangle => &[AxisV1::X, AxisV1::Y],
                Self::BoundingBox | Self::Box => &[AxisV1::X, AxisV1::Y, AxisV1::Z],
            }
        }

        /// Active parameter option names in prompt order (`_sync_options`).
        pub const fn active_parameter_names(self) -> &'static [&'static str] {
            match self {
                Self::Line => &["PointCountX", "DegreeX"],
                Self::Rectangle => &["PointCountX", "PointCountY", "DegreeX", "DegreeY"],
                Self::BoundingBox | Self::Box => &[
                    "PointCountX",
                    "PointCountY",
                    "PointCountZ",
                    "DegreeX",
                    "DegreeY",
                    "DegreeZ",
                ],
            }
        }

        /// Canonical controller mode label.
        pub const fn label(self) -> &'static str {
            match self {
                Self::BoundingBox => "BoundingBox",
                Self::Line => "Line",
                Self::Rectangle => "Rectangle",
                Self::Box => "Box",
            }
        }
    }

    /// Captive geometry classification supplied by the host picker.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum CaptiveKindV1 {
        UntrimmedSurface,
        TrimmedSurface,
        Polysurface,
        Solid,
        Curve,
        Point,
        Mesh,
    }

    /// Optional exact NURBS surface control-net witness facts.
    #[derive(Clone, Debug, PartialEq)]
    pub struct SurfaceControlNetV1 {
        pub degrees: [u32; 2],
        pub knots_u: Vec<f64>,
        pub knots_v: Vec<f64>,
        pub control_points: Vec<Point3>,
        pub weights: Vec<f64>,
    }

    /// Authoritative captive admission facts supplied by the host/picker.
    #[derive(Clone, Debug, PartialEq)]
    pub struct CaptiveFactV1 {
        pub operand: OperandRefV1,
        pub kind: CaptiveKindV1,
        pub trimmed: bool,
        pub is_solid: bool,
        pub is_controller: bool,
        pub rest: Vec<u8>,
        pub recipe_ref: Option<Vec<u8>>,
        pub surface_net: Option<SurfaceControlNetV1>,
    }

    /// Family-specific initial snapshot for `CageEditSurface`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: CageOperationV1,
        pub controller: ControllerModeV1,
        pub cplane: CPlaneFrameV1,
        pub counts: [u32; 3],
        pub degrees: [u32; 3],
        pub captives: Vec<CaptiveFactV1>,
    }

    /// Complete versioned initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Unsupported reference-help options that must refuse truthfully by name.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum UnsupportedCageOptionV1 {
        Global,
        Local,
        Refit,
    }

    impl UnsupportedCageOptionV1 {
        /// Canonical option name for explicit refusal diagnostics.
        pub const fn name(self) -> &'static str {
            match self {
                Self::Global => "Global",
                Self::Local => "Local",
                Self::Refit => "Refit",
            }
        }
    }

    /// Parsed interactive user input variants.
    ///
    /// Numeric parameter counts/degrees arrive as `f64` so fractional,
    /// non-finite, and out-of-bounds values are validated before converting to
    /// `u32`/`usize`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        ControllerMode(ControllerModeV1),
        ActiveAxisPointCount { axis: AxisV1, count: f64 },
        ActiveAxisDegree { axis: AxisV1, degree: f64 },
        ControllerPoint(Point3),
        BoxHeight(f64),
        CaptiveSelection(Vec<CaptiveFactV1>),
        UnsupportedOption(UnsupportedCageOptionV1),
    }

    /// Service kind discriminator for [`ServiceCorrelationV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveCageAdmission,
        /// OURS: distinct kind for wrong-kind reply refusal controls.
        UnexpectedKindControl,
    }

    /// Correlation envelope binding one outstanding service request to its reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Family-specific service request payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        ResolveCageAdmission {
            controller: ControllerModeV1,
            controller_points: Vec<Point3>,
            height: Option<f64>,
            counts: [u32; 3],
            degrees: [u32; 3],
            captives: Vec<CaptiveFactV1>,
        },
    }

    /// Versioned service request emitted via [`StepOutcomeV1::AwaitService`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    impl ServiceRequestV1 {
        /// Validates envelope version, correlation identity, resource bounds,
        /// finite coordinates, and captive/parameter invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "CageEdit: service request schema_version {} is not supported (expected {})",
                        self.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_service_correlation_identity(&self.correlation)?;
            let FamilyServiceRequestV1::ResolveCageAdmission {
                controller,
                controller_points,
                height,
                counts,
                degrees,
                captives,
            } = &self.request;
            let records = checked_sum(
                None,
                &[
                    controller_points.len(),
                    count_captive_records(captives).ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::LimitExceeded,
                            None,
                            FamilyFieldV1::Captives,
                            "CageEdit: captive record count overflows",
                            false,
                        )
                    })?,
                ],
            )?;
            if records > MAX_RECORDS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    None,
                    FamilyFieldV1::Captives,
                    format!(
                        "CageEdit: service request record count {records} exceeds {MAX_RECORDS_V1}"
                    ),
                    false,
                ));
            }
            let payload = payload_of_captives(captives).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    None,
                    FamilyFieldV1::Rest,
                    "CageEdit: service request payload size overflows",
                    false,
                )
            })?;
            if payload > MAX_PAYLOAD_BYTES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    None,
                    FamilyFieldV1::Rest,
                    format!("CageEdit: payload size {payload} exceeds {MAX_PAYLOAD_BYTES_V1}"),
                    false,
                ));
            }
            for point in controller_points {
                validate_finite_point(*point, None, FamilyFieldV1::ControllerPoint)?;
            }
            if let Some(h) = height {
                validate_finite_scalar(*h, None, FamilyFieldV1::BoxHeight)?;
            }
            validate_parameter_arrays(*controller, *counts, *degrees, None)?;
            validate_captive_slice(captives, self.correlation.base_revision, None, None)?;
            Ok(())
        }
    }

    /// Validated captive admission record returned by the exact service.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ExactCaptiveRefV1 {
        pub operand: OperandRefV1,
        pub rest: Vec<u8>,
        pub recipe_ref: Vec<u8>,
        pub exact_ref: ExactRefV1,
    }

    /// Typed service refusal wrapper.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Family-specific service reply payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        CageAdmissionResolved {
            origin: Point3,
            axes: [Point3; 3],
            normalized_counts: [u32; 3],
            normalized_degrees: [u32; 3],
            exact_captive_refs: Vec<ExactCaptiveRefV1>,
            recipe_valid: bool,
        },
        NamedRefusal(NamedRefusal),
    }

    /// Versioned service reply fed back into [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    impl ServiceReplyV1 {
        /// Validates reply version, correlation identity, resource bounds, and
        /// finite geometry fields before use.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "CageEdit: service reply schema_version {} is not supported (expected {})",
                        self.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_service_correlation_identity(&self.correlation)?;
            match &self.result {
                FamilyServiceResultV1::CageAdmissionResolved {
                    origin,
                    axes,
                    normalized_counts: _,
                    normalized_degrees: _,
                    exact_captive_refs,
                    recipe_valid: _,
                } => {
                    validate_finite_point(*origin, None, FamilyFieldV1::Frame)?;
                    for axis in axes {
                        validate_finite_point(*axis, None, FamilyFieldV1::Frame)?;
                    }
                    let records =
                        count_exact_captive_records(exact_captive_refs).ok_or_else(|| {
                            make_error(
                                ErrorCodeV1::LimitExceeded,
                                None,
                                FamilyFieldV1::ServiceReply,
                                "CageEdit: service reply record count overflows",
                                false,
                            )
                        })?;
                    if records > MAX_RECORDS_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            None,
                            FamilyFieldV1::ServiceReply,
                            format!(
                                "CageEdit: service reply record count {records} exceeds {MAX_RECORDS_V1}"
                            ),
                            false,
                        ));
                    }
                    let payload =
                        payload_of_exact_captives(exact_captive_refs).ok_or_else(|| {
                            make_error(
                                ErrorCodeV1::LimitExceeded,
                                None,
                                FamilyFieldV1::ServiceReply,
                                "CageEdit: service reply payload size overflows",
                                false,
                            )
                        })?;
                    if payload > MAX_PAYLOAD_BYTES_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            None,
                            FamilyFieldV1::ServiceReply,
                            format!(
                                "CageEdit: service reply payload size {payload} exceeds {MAX_PAYLOAD_BYTES_V1}"
                            ),
                            false,
                        ));
                    }
                    Ok(())
                }
                FamilyServiceResultV1::NamedRefusal(named) => {
                    validate_error_envelope(&named.error)?;
                    if let Some(corr) = &named.error.correlation {
                        if corr.session_id != self.correlation.session_id
                            || corr.document_id != self.correlation.document_id
                            || corr.document_revision != self.correlation.base_revision
                        {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                None,
                                FamilyFieldV1::ServiceReply,
                                "CageEdit: named refusal correlation does not match service reply",
                                false,
                            ));
                        }
                    }
                    Ok(())
                }
            }
        }
    }

    /// Discriminated event payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// Versioned event fed to [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Prompt stage of the `CageEdit` session.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum PromptStageV1 {
        SelectCaptives,
        StartOfLine,
        EndOfLine,
        FirstCornerOfRectangle,
        OtherCornerOfRectangle,
        FirstCornerOfBoxBase,
        OtherCornerOfBoxBase,
        BoxHeight,
    }

    impl PromptStageV1 {
        /// Source-compatible prompt text (`CageEditCmd.steps` / `_CONTROLLER_STEPS`).
        pub const fn text(self) -> &'static str {
            match self {
                Self::SelectCaptives => PROMPT_SELECT_CAPTIVES,
                Self::StartOfLine => "Start of line:",
                Self::EndOfLine => "End of line:",
                Self::FirstCornerOfRectangle => "First corner of rectangle:",
                Self::OtherCornerOfRectangle => "Other corner of rectangle:",
                Self::FirstCornerOfBoxBase => "First corner of base:",
                Self::OtherCornerOfBoxBase => "Other corner of base:",
                Self::BoxHeight => "Height:",
            }
        }
    }

    /// Active-axis parameter option exposed at a prompt (`CageEditCmd._sync_options`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActiveParameterOptionV1 {
        PointCountX(u32),
        PointCountY(u32),
        PointCountZ(u32),
        DegreeX(u32),
        DegreeY(u32),
        DegreeZ(u32),
    }

    impl ActiveParameterOptionV1 {
        /// Canonical option name (`PointCountX`..`DegreeZ`).
        pub const fn name(self) -> &'static str {
            match self {
                Self::PointCountX(_) => "PointCountX",
                Self::PointCountY(_) => "PointCountY",
                Self::PointCountZ(_) => "PointCountZ",
                Self::DegreeX(_) => "DegreeX",
                Self::DegreeY(_) => "DegreeY",
                Self::DegreeZ(_) => "DegreeZ",
            }
        }
    }

    /// Prompt snapshot emitted by [`StepOutcomeV1::AwaitInput`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyPromptV1 {
        pub stage: PromptStageV1,
        pub prompt: String,
        pub controller: ControllerModeV1,
        pub active_options: Vec<ActiveParameterOptionV1>,
        pub staged_captive_ids: Vec<ObjectIdV1>,
        pub staged_controller_points: Vec<Point3>,
        pub staged_box_height: Option<f64>,
    }

    /// Declared source-compatible session actions offered at a prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        SelectCaptives,
        SwitchControllerMode,
        SetActiveAxisParameter,
        PickControllerPoint,
        PickBoxHeight,
        Cancel,
    }

    /// Typed reason for a zero-change completion.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        EmptyCaptiveSelection,
    }

    /// Document history intent for an emitted [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Preserved limited producer mode (`CageEditCmd.LIMITATION`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum CageProducerV1 {
        LimitedStructurePreserving,
    }

    /// Admitted captive binding entry inside [`FamilyPlanV1::CageBinding`].
    ///
    /// `recipe_ref` is an admission fact only; [`PersistedCageBindingV1`] omits
    /// it to preserve the existing saved `origin/axes/degrees/counts/captives[{id,rest}]`
    /// schema (`_build_cage_from_frame`).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct CaptiveBindingV1 {
        pub id: ObjectIdV1,
        pub rest: Vec<u8>,
        pub recipe_ref: Vec<u8>,
    }

    /// Existing saved captive record schema (`{id, rest}`).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct PersistedCaptiveRecordV1 {
        pub id: ObjectIdV1,
        pub rest: Vec<u8>,
    }

    /// Existing saved cage binding schema (`origin`, `axes`, `degrees`,
    /// `counts`, `captives:[{id,rest}]`).
    #[derive(Clone, Debug, PartialEq)]
    pub struct PersistedCageBindingV1 {
        pub origin: Point3,
        pub axes: [Point3; 3],
        pub degrees: [u32; 3],
        pub counts: [u32; 3],
        pub captives: Vec<PersistedCaptiveRecordV1>,
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        CageBinding {
            controller: ControllerModeV1,
            origin: Point3,
            axes: [Point3; 3],
            degrees: Vec<u32>,
            counts: Vec<u32>,
            captives: Vec<CaptiveBindingV1>,
            producer: CageProducerV1,
        },
    }

    /// Immutable versioned execution intent for `CageEditSurface`.
    ///
    /// `consume_ids` is always empty because captives are updated in place
    /// preserving their stable object IDs.
    #[derive(Clone, Debug, PartialEq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<ObjectIdV1>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    impl PlanV1 {
        /// Re-validates version, correlation identity, resource bounds,
        /// non-deletion, frame validity via `pure_core::cage::Cage::new`,
        /// parameter shape, captive uniqueness, and `rest`/`recipe_ref` facts.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "CageEdit: unsupported PlanV1 schema_version {}; expected {}",
                        self.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            if self.correlation.session_id == 0
                || is_nil_id(self.correlation.document_id)
                || self.correlation.request_id == 0
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "CageEdit: plan correlation requires nonzero session_id, nonzero request_id, and nonnil document_id",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "CageEdit: captives are deformed in place; consume_ids must be empty",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Plan,
                    "CageEdit: plan requires ExistingSingleRecordOnApply history intent",
                    false,
                ));
            }
            let FamilyPlanV1::CageBinding {
                controller,
                origin,
                axes,
                degrees,
                counts,
                captives,
                producer,
            } = &self.family;
            if *producer != CageProducerV1::LimitedStructurePreserving {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Plan,
                    "CageEdit: plan requires LimitedStructurePreserving producer",
                    false,
                ));
            }
            let operand_records = count_operand_records(&self.expected_operands, corr)?;
            let total_records = checked_sum(
                corr,
                &[operand_records, self.consume_ids.len(), captives.len()],
            )?;
            if total_records > MAX_RECORDS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    format!("CageEdit: plan record count {total_records} exceeds {MAX_RECORDS_V1}"),
                    false,
                ));
            }
            // One controller cage object is planned.
            if 1 > MAX_OUTPUT_INSTANCES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "CageEdit: plan exceeds output instance limit",
                    false,
                ));
            }
            let mut payload = 0usize;
            for c in captives {
                payload = payload
                    .checked_add(c.rest.len())
                    .and_then(|n| n.checked_add(c.recipe_ref.len()))
                    .ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Rest,
                            "CageEdit: plan payload size overflows",
                            false,
                        )
                    })?;
            }
            if payload > MAX_PAYLOAD_BYTES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Rest,
                    format!("CageEdit: plan payload size {payload} exceeds {MAX_PAYLOAD_BYTES_V1}"),
                    false,
                ));
            }
            validate_operands(&self.expected_operands, corr)?;
            let (Some(d0), Some(d1), Some(d2)) = (degrees.first(), degrees.get(1), degrees.get(2))
            else {
                return Err(make_error(
                    ErrorCodeV1::InvalidParameterShape,
                    corr,
                    FamilyFieldV1::Degrees,
                    format!(
                        "CageEdit: binding degrees must have length 3, got {}",
                        degrees.len()
                    ),
                    false,
                ));
            };
            if degrees.len() != 3 {
                return Err(make_error(
                    ErrorCodeV1::InvalidParameterShape,
                    corr,
                    FamilyFieldV1::Degrees,
                    format!(
                        "CageEdit: binding degrees must have length 3, got {}",
                        degrees.len()
                    ),
                    false,
                ));
            }
            let (Some(c0), Some(c1), Some(c2)) = (counts.first(), counts.get(1), counts.get(2))
            else {
                return Err(make_error(
                    ErrorCodeV1::InvalidParameterShape,
                    corr,
                    FamilyFieldV1::Counts,
                    format!(
                        "CageEdit: binding counts must have length 3, got {}",
                        counts.len()
                    ),
                    false,
                ));
            };
            if counts.len() != 3 {
                return Err(make_error(
                    ErrorCodeV1::InvalidParameterShape,
                    corr,
                    FamilyFieldV1::Counts,
                    format!(
                        "CageEdit: binding counts must have length 3, got {}",
                        counts.len()
                    ),
                    false,
                ));
            }
            validate_finite_point(*origin, corr, FamilyFieldV1::Frame)?;
            for axis in axes {
                validate_finite_point(*axis, corr, FamilyFieldV1::Frame)?;
            }
            let deg_arr = [*d0, *d1, *d2];
            let cnt_arr = [*c0, *c1, *c2];
            for &c in &cnt_arr {
                if c > MAX_CAGE_POINT_COUNT {
                    return Err(make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Counts,
                        format!(
                            "CageEdit: PointCount {c} exceeds implementation limit {MAX_CAGE_POINT_COUNT}"
                        ),
                        false,
                    ));
                }
            }
            for &d in &deg_arr {
                if d > MAX_CAGE_DEGREE {
                    return Err(make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Degrees,
                        format!(
                            "CageEdit: Degree {d} exceeds implementation limit {MAX_CAGE_DEGREE}"
                        ),
                        false,
                    ));
                }
            }
            validate_resolved_cage(*controller, *origin, *axes, deg_arr, cnt_arr, corr)?;

            if captives.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Captives,
                    "CageEdit: select the objects to edit",
                    false,
                ));
            }
            let mut seen_captives = BTreeSet::new();
            for captive in captives {
                if is_nil_id(captive.id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Captives,
                        "CageEdit: captive object ID must be non-nil",
                        false,
                    ));
                }
                if !seen_captives.insert(captive.id) {
                    return Err(make_error(
                        ErrorCodeV1::DuplicateCaptive,
                        corr,
                        FamilyFieldV1::Captives,
                        "CageEdit: duplicate captive object ID",
                        false,
                    ));
                }
                if captive.rest.is_empty() {
                    return Err(make_error(
                        ErrorCodeV1::MissingRest,
                        corr,
                        FamilyFieldV1::Rest,
                        "CageEdit: captive is missing required exact rest geometry",
                        false,
                    ));
                }
                if captive.recipe_ref.is_empty() {
                    return Err(make_error(
                        ErrorCodeV1::InvalidRecipe,
                        corr,
                        FamilyFieldV1::Recipe,
                        "CageEdit: captive has empty recipe reference",
                        false,
                    ));
                }
            }
            let expected_ids: BTreeSet<ObjectIdV1> =
                self.expected_operands.iter().map(|o| o.object_id).collect();
            if expected_ids != seen_captives || self.expected_operands.len() != captives.len() {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "CageEdit: expected_operands must match the admitted captive IDs",
                    false,
                ));
            }
            Ok(())
        }

        /// Extracts the persisted binding schema (`origin`, `axes`, `degrees`,
        /// `counts`, `captives[{id, rest}]`), omitting the admission-only
        /// `recipe_ref`.
        pub fn to_persisted_binding_schema(&self) -> Result<PersistedCageBindingV1, ErrorV1> {
            self.validate()?;
            let FamilyPlanV1::CageBinding {
                origin,
                axes,
                degrees,
                counts,
                captives,
                ..
            } = &self.family;
            let (Some(&d0), Some(&d1), Some(&d2)) =
                (degrees.first(), degrees.get(1), degrees.get(2))
            else {
                return Err(make_error(
                    ErrorCodeV1::InvalidParameterShape,
                    Some(self.correlation),
                    FamilyFieldV1::Degrees,
                    "CageEdit: binding degrees must have length 3",
                    false,
                ));
            };
            let (Some(&c0), Some(&c1), Some(&c2)) = (counts.first(), counts.get(1), counts.get(2))
            else {
                return Err(make_error(
                    ErrorCodeV1::InvalidParameterShape,
                    Some(self.correlation),
                    FamilyFieldV1::Counts,
                    "CageEdit: binding counts must have length 3",
                    false,
                ));
            };
            Ok(PersistedCageBindingV1 {
                origin: *origin,
                axes: *axes,
                degrees: [d0, d1, d2],
                counts: [c0, c1, c2],
                captives: captives
                    .iter()
                    .map(|c| PersistedCaptiveRecordV1 {
                        id: c.id,
                        rest: c.rest.clone(),
                    })
                    .collect(),
            })
        }
    }

    /// Step outcome enum.
    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)]
    pub enum StepOutcomeV1 {
        AwaitInput {
            prompt: FamilyPromptV1,
            diagnostic: Option<ErrorV1>,
            actions: Vec<ActionV1>,
        },
        AwaitService {
            request: ServiceRequestV1,
        },
        Ready {
            plan: PlanV1,
        },
        NoChange {
            reason: FamilyNoChangeV1,
        },
        Refused {
            error: ErrorV1,
            terminal: bool,
        },
        Cancelled,
    }

    /// Versioned step result returned by [`Session::begin`] and [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    impl StepV1 {
        /// Re-validates envelope version, correlation, and nested outcome payloads.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(self.correlation),
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "CageEdit: unsupported StepV1 schema_version {}; expected {}",
                        self.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            if self.correlation.session_id == 0
                || is_nil_id(self.correlation.document_id)
                || self.correlation.request_id == 0
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::Correlation,
                    "CageEdit: step correlation requires nonzero session_id, nonzero request_id, and nonnil document_id",
                    false,
                ));
            }
            match &self.outcome {
                StepOutcomeV1::AwaitInput {
                    prompt,
                    diagnostic,
                    actions,
                } => {
                    if prompt.prompt.len() > MAX_TEXT_BYTES_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            Some(self.correlation),
                            FamilyFieldV1::Input,
                            "CageEdit: prompt text exceeds limit",
                            false,
                        ));
                    }
                    if actions.len() > MAX_RECORDS_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            Some(self.correlation),
                            FamilyFieldV1::Input,
                            "CageEdit: actions exceed record limit",
                            false,
                        ));
                    }
                    if let Some(diag) = diagnostic {
                        validate_error_envelope(diag)?;
                    }
                    Ok(())
                }
                StepOutcomeV1::AwaitService { request } => request.validate(),
                StepOutcomeV1::Ready { plan } => {
                    if plan.correlation != self.correlation {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            Some(self.correlation),
                            FamilyFieldV1::Correlation,
                            "CageEdit: plan correlation does not match step correlation",
                            false,
                        ));
                    }
                    plan.validate()
                }
                StepOutcomeV1::Refused { error, .. } => validate_error_envelope(error),
                StepOutcomeV1::NoChange { .. } | StepOutcomeV1::Cancelled => Ok(()),
            }
        }
    }

    /// Typed error codes for V1 and the `cage_session` family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ErrorCodeV1 {
        UnsupportedVersion,
        InvalidIdentity,
        StaleRevision,
        DuplicateRequest,
        OutOfOrderRequest,
        ReplyMismatch,
        UnexpectedService,
        NonFinite,
        LimitExceeded,
        UnsupportedRoute,
        AlreadyComplete,
        CageAsCaptive,
        TrimmedOrSolidCaptive,
        InvalidParameterShape,
        MissingRest,
        DuplicateCaptive,
        InvalidRecipe,
    }

    /// Typed diagnostic field locator.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        Operands,
        Frame,
        Input,
        ServiceReply,
        Plan,
        ConsumeIds,
        Session,
        Captives,
        Counts,
        Degrees,
        ControllerPoint,
        BoxHeight,
        Rest,
        Recipe,
    }

    /// Versioned error payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ErrorV1 {
        pub schema_version: u32,
        pub code: ErrorCodeV1,
        pub correlation: Option<CorrelationV1>,
        pub field: FamilyFieldV1,
        pub diagnostic: String,
        pub retryable: bool,
    }

    #[derive(Clone, Debug, PartialEq)]
    struct PendingService {
        correlation: ServiceCorrelationV1,
        controller: ControllerModeV1,
        controller_points: Vec<Point3>,
        height: Option<f64>,
        counts: [u32; 3],
        degrees: [u32; 3],
        captives: Vec<CaptiveFactV1>,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Phase {
        AwaitInput,
        AwaitService,
        Closed,
    }

    /// Independent offline state machine for `CageEdit` (`CageEditSurface`).
    ///
    /// Sessions share no mutable global state and own their request watermarks,
    /// controller selection, active-axis parameters, staged captive facts, and
    /// controller-local pick answers.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        operands: Vec<OperandRefV1>,
        controller: ControllerModeV1,
        cplane: CPlaneFrameV1,
        counts: [u32; 3],
        degrees: [u32; 3],
        captives: Vec<CaptiveFactV1>,
        controller_points: Vec<Point3>,
        box_height: Option<f64>,
        stage: PromptStageV1,
        pending: Option<PendingService>,
        phase: Phase,
    }

    impl Session {
        /// Validates the complete initial snapshot before constructing a session.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let corr = Some(input.correlation);
            if input.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "CageEdit: unsupported InputV1 schema_version {}; expected {}",
                        input.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            if input.correlation.session_id == 0 || is_nil_id(input.correlation.document_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "CageEdit: begin requires nonzero session_id and nonnil document_id",
                    false,
                ));
            }
            if input.correlation.request_id != 1 {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "CageEdit: begin requires request_id 1, got {}",
                        input.correlation.request_id
                    ),
                    false,
                ));
            }

            let operand_records = count_operand_records(&input.operands, corr)?;
            let captive_records =
                count_captive_records(&input.family.captives).ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Captives,
                        "CageEdit: input captive record count overflows",
                        false,
                    )
                })?;
            let total_records = checked_sum(corr, &[operand_records, captive_records])?;
            if total_records > MAX_RECORDS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Input,
                    format!(
                        "CageEdit: input record count {total_records} exceeds V1 limit {MAX_RECORDS_V1}"
                    ),
                    false,
                ));
            }
            let payload = payload_of_captives(&input.family.captives).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Rest,
                    "CageEdit: input payload size overflows",
                    false,
                )
            })?;
            if payload > MAX_PAYLOAD_BYTES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Rest,
                    format!(
                        "CageEdit: input payload size {payload} exceeds V1 limit {MAX_PAYLOAD_BYTES_V1}"
                    ),
                    false,
                ));
            }

            if let Some(frame) = &input.frame {
                validate_frame(frame, corr)?;
            }
            validate_frame(&input.family.cplane, corr)?;
            validate_operands(&input.operands, corr)?;
            check_operand_revisions(&input.operands, input.correlation.document_revision, corr)?;
            validate_parameter_arrays(
                input.family.controller,
                input.family.counts,
                input.family.degrees,
                corr,
            )?;

            if input.family.operation.descriptor().validate().is_err() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Session,
                    "CageEdit: internal descriptor validation failed",
                    false,
                ));
            }

            if !input.family.captives.is_empty() {
                validate_captive_slice(
                    &input.family.captives,
                    input.correlation.document_revision,
                    Some(&input.operands),
                    corr,
                )?;
            }

            let controller = input.family.controller;
            let has_captives = !input.family.captives.is_empty();
            let mut session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                operands: input.operands,
                controller,
                cplane: input.family.cplane,
                counts: input.family.counts,
                degrees: input.family.degrees,
                captives: input.family.captives,
                controller_points: Vec::new(),
                box_height: None,
                stage: if has_captives {
                    initial_controller_stage(controller)
                } else {
                    PromptStageV1::SelectCaptives
                },
                pending: None,
                phase: Phase::AwaitInput,
            };

            let step = if has_captives && controller == ControllerModeV1::BoundingBox {
                session.enter_service_admission(input.correlation)?
            } else {
                StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: input.correlation,
                    outcome: StepOutcomeV1::AwaitInput {
                        prompt: session.prompt_snapshot(),
                        diagnostic: None,
                        actions: session.prompt_actions(),
                    },
                }
            };
            Ok((session, step))
        }

        /// Advances the session with one parsed user input or one correlated
        /// service reply. Rejected envelope/version/correlation/bound events
        /// leave state and request watermark completely unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            // 1. Closed session is always checked first.
            if self.phase == Phase::Closed {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Session,
                    "CageEdit: session is already complete",
                    false,
                ));
            }

            // 2. Envelope schema version, payload bounds, and finite checks.
            if event.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "CageEdit: unsupported EventV1 schema_version {}; expected {}",
                        event.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_event_value(&event.value, Some(event.correlation))?;

            // 3. Identity and document revision checks.
            if event.correlation.session_id == 0 || is_nil_id(event.correlation.document_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    "CageEdit: event correlation requires nonzero session_id and nonnil document_id",
                    false,
                ));
            }
            if event.correlation.session_id != self.session_id
                || event.correlation.document_id != self.document_id
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    "CageEdit: event session_id or document_id does not match this session",
                    false,
                ));
            }
            if event.correlation.document_revision != self.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    format!(
                        "CageEdit: event document_revision {} does not match session revision {}",
                        event.correlation.document_revision, self.document_revision
                    ),
                    false,
                ));
            }

            // 4. Request sequence check.
            let expected_request_id = self.last_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    "CageEdit: request_id counter overflow",
                    false,
                )
            })?;
            if event.correlation.request_id <= self.last_request_id {
                return Err(make_error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    format!(
                        "CageEdit: duplicate or already-accepted request_id {} (watermark {})",
                        event.correlation.request_id, self.last_request_id
                    ),
                    false,
                ));
            }
            if event.correlation.request_id != expected_request_id {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    format!(
                        "CageEdit: expected next request_id {}, got {}",
                        expected_request_id, event.correlation.request_id
                    ),
                    false,
                ));
            }

            // 5. Pending-service correlation or family transition.
            match event.value {
                EventValueV1::ServiceReply(reply) => {
                    self.handle_service_reply(event.correlation, reply)
                }
                EventValueV1::Parsed(parsed) => self.handle_parsed_input(event.correlation, parsed),
            }
        }

        /// Returns whether the session has reached a terminal state.
        pub fn is_closed(&self) -> bool {
            self.phase == Phase::Closed
        }

        /// Returns the last accepted request ID watermark.
        pub const fn last_request_id(&self) -> u64 {
            self.last_request_id
        }

        /// Returns the active controller mode.
        pub const fn controller(&self) -> ControllerModeV1 {
            self.controller
        }

        /// Returns only the active-axis parameter options for the current controller.
        pub fn active_parameters(&self) -> Vec<ActiveParameterOptionV1> {
            active_options_for(self.controller, self.counts, self.degrees)
        }

        /// Returns staged controller pick points in order.
        pub fn staged_controller_points(&self) -> &[Point3] {
            &self.controller_points
        }

        /// Returns the staged Box height if any.
        pub const fn staged_box_height(&self) -> Option<f64> {
            self.box_height
        }

        /// Returns the staged captives.
        pub fn staged_captives(&self) -> &[CaptiveFactV1] {
            &self.captives
        }

        /// Returns the current `[nx, ny, nz]` counts.
        pub const fn counts(&self) -> [u32; 3] {
            self.counts
        }

        /// Returns the current `[dx, dy, dz]` degrees.
        pub const fn degrees(&self) -> [u32; 3] {
            self.degrees
        }

        fn last_correlation(&self) -> CorrelationV1 {
            CorrelationV1 {
                session_id: self.session_id,
                request_id: self.last_request_id,
                document_id: self.document_id,
                document_revision: self.document_revision,
            }
        }

        fn prompt_snapshot(&self) -> FamilyPromptV1 {
            FamilyPromptV1 {
                stage: self.stage,
                prompt: self.stage.text().to_string(),
                controller: self.controller,
                active_options: self.active_parameters(),
                staged_captive_ids: self.captives.iter().map(|c| c.operand.object_id).collect(),
                staged_controller_points: self.controller_points.clone(),
                staged_box_height: self.box_height,
            }
        }

        fn prompt_actions(&self) -> Vec<ActionV1> {
            let mut actions = match self.stage {
                PromptStageV1::SelectCaptives => vec![ActionV1::SelectCaptives],
                PromptStageV1::BoxHeight => vec![ActionV1::PickBoxHeight],
                _ => vec![ActionV1::PickControllerPoint],
            };
            actions.push(ActionV1::SwitchControllerMode);
            actions.push(ActionV1::SetActiveAxisParameter);
            actions.push(ActionV1::Cancel);
            actions
        }

        fn retry_step(&mut self, correlation: CorrelationV1, diagnostic: ErrorV1) -> StepV1 {
            self.last_request_id = correlation.request_id;
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: self.prompt_snapshot(),
                    diagnostic: Some(diagnostic),
                    actions: self.prompt_actions(),
                },
            }
        }

        fn await_input_step(&mut self, correlation: CorrelationV1) -> StepV1 {
            self.last_request_id = correlation.request_id;
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: self.prompt_snapshot(),
                    diagnostic: None,
                    actions: self.prompt_actions(),
                },
            }
        }

        fn refuse_terminal(&mut self, correlation: CorrelationV1, error: ErrorV1) -> StepV1 {
            self.last_request_id = correlation.request_id;
            self.pending = None;
            self.phase = Phase::Closed;
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::Refused {
                    error,
                    terminal: true,
                },
            }
        }

        fn enter_service_admission(
            &mut self,
            correlation: CorrelationV1,
        ) -> Result<StepV1, ErrorV1> {
            let service_id = self.next_service_request_id;
            self.next_service_request_id =
                self.next_service_request_id.checked_add(1).ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        Some(correlation),
                        FamilyFieldV1::Correlation,
                        "CageEdit: service_request_id counter overflow",
                        false,
                    )
                })?;
            let svc_corr = ServiceCorrelationV1 {
                session_id: self.session_id,
                service_request_id: service_id,
                document_id: self.document_id,
                base_revision: self.document_revision,
                kind: FamilyServiceKindV1::ResolveCageAdmission,
            };
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: svc_corr,
                request: FamilyServiceRequestV1::ResolveCageAdmission {
                    controller: self.controller,
                    controller_points: self.controller_points.clone(),
                    height: self.box_height,
                    counts: self.counts,
                    degrees: self.degrees,
                    captives: self.captives.clone(),
                },
            };
            self.pending = Some(PendingService {
                correlation: svc_corr,
                controller: self.controller,
                controller_points: self.controller_points.clone(),
                height: self.box_height,
                counts: self.counts,
                degrees: self.degrees,
                captives: self.captives.clone(),
            });
            self.phase = Phase::AwaitService;
            self.last_request_id = correlation.request_id;
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitService { request },
            })
        }

        fn handle_parsed_input(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            if self.phase == Phase::AwaitService {
                return match parsed {
                    ParsedInputV1::Cancel => {
                        self.last_request_id = correlation.request_id;
                        self.pending = None;
                        self.phase = Phase::Closed;
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Cancelled,
                        })
                    }
                    _ => Err(make_error(
                        ErrorCodeV1::OutOfOrderRequest,
                        Some(correlation),
                        FamilyFieldV1::Input,
                        "CageEdit: session is awaiting ResolveCageAdmission service reply",
                        false,
                    )),
                };
            }

            match parsed {
                ParsedInputV1::Cancel | ParsedInputV1::Enter => {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    })
                }
                ParsedInputV1::ControllerMode(new_mode) => {
                    self.controller = new_mode;
                    // Mode changes MUST discard controller-local answers while
                    // keeping staged captives (`CageEditCmd.on_mode`).
                    self.controller_points.clear();
                    self.box_height = None;
                    if self.captives.is_empty() {
                        self.stage = PromptStageV1::SelectCaptives;
                        Ok(self.await_input_step(correlation))
                    } else if new_mode == ControllerModeV1::BoundingBox {
                        self.stage = PromptStageV1::SelectCaptives;
                        self.enter_service_admission(correlation)
                    } else {
                        self.stage = initial_controller_stage(new_mode);
                        Ok(self.await_input_step(correlation))
                    }
                }
                ParsedInputV1::ActiveAxisPointCount { axis, count } => {
                    if !self.controller.active_axes().contains(&axis) {
                        return Ok(self.retry_step(
                            correlation,
                            make_error(
                                ErrorCodeV1::InvalidParameterShape,
                                Some(correlation),
                                FamilyFieldV1::Counts,
                                format!(
                                    "CageEdit: PointCount{} is inactive for {} controller",
                                    axis.suffix(),
                                    self.controller.label()
                                ),
                                true,
                            ),
                        ));
                    }
                    if count.fract() != 0.0 || count < f64::from(MIN_CAGE_POINT_COUNT) {
                        return Ok(self.retry_step(
                            correlation,
                            make_error(
                                ErrorCodeV1::InvalidParameterShape,
                                Some(correlation),
                                FamilyFieldV1::Counts,
                                "CageEdit: PointCount must be an integer >= 2",
                                true,
                            ),
                        ));
                    }
                    self.counts[axis.index()] = count as u32;
                    Ok(self.await_input_step(correlation))
                }
                ParsedInputV1::ActiveAxisDegree { axis, degree } => {
                    if !self.controller.active_axes().contains(&axis) {
                        return Ok(self.retry_step(
                            correlation,
                            make_error(
                                ErrorCodeV1::InvalidParameterShape,
                                Some(correlation),
                                FamilyFieldV1::Degrees,
                                format!(
                                    "CageEdit: Degree{} is inactive for {} controller",
                                    axis.suffix(),
                                    self.controller.label()
                                ),
                                true,
                            ),
                        ));
                    }
                    if degree.fract() != 0.0 || degree < f64::from(MIN_CAGE_DEGREE) {
                        return Ok(self.retry_step(
                            correlation,
                            make_error(
                                ErrorCodeV1::InvalidParameterShape,
                                Some(correlation),
                                FamilyFieldV1::Degrees,
                                "CageEdit: Degree must be an integer >= 1",
                                true,
                            ),
                        ));
                    }
                    self.degrees[axis.index()] = degree as u32;
                    Ok(self.await_input_step(correlation))
                }
                ParsedInputV1::UnsupportedOption(opt) => Ok(self.retry_step(
                    correlation,
                    make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::Input,
                        format!(
                            "CageEdit: {} is not implemented yet ({})",
                            opt.name(),
                            OFFLINE_NOTICE
                        ),
                        true,
                    ),
                )),
                ParsedInputV1::Text(text) => {
                    let trimmed = text.trim();
                    let msg = if trimmed.eq_ignore_ascii_case("global") {
                        format!("CageEdit: Global influence is not implemented yet ({OFFLINE_NOTICE})")
                    } else if trimmed.eq_ignore_ascii_case("local") {
                        format!("CageEdit: Local influence is not implemented yet ({OFFLINE_NOTICE})")
                    } else if trimmed.eq_ignore_ascii_case("refit") {
                        format!("CageEdit: Refitting is not implemented yet ({OFFLINE_NOTICE})")
                    } else {
                        format!("CageEdit: unexpected text input {trimmed:?} at current prompt")
                    };
                    Ok(self.retry_step(
                        correlation,
                        make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            Some(correlation),
                            FamilyFieldV1::Input,
                            msg,
                            true,
                        ),
                    ))
                }
                ParsedInputV1::Select(_) => Ok(self.retry_step(
                    correlation,
                    make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::Captives,
                        "CageEdit: bare operand IDs lack captive exact-surface facts; supply CaptiveSelection",
                        true,
                    ),
                )),
                ParsedInputV1::CaptiveSelection(captives) => {
                    if self.stage != PromptStageV1::SelectCaptives {
                        return Ok(self.retry_step(
                            correlation,
                            make_error(
                                ErrorCodeV1::UnsupportedRoute,
                                Some(correlation),
                                FamilyFieldV1::Captives,
                                "CageEdit: captive selection is only accepted at captive selection prompt",
                                true,
                            ),
                        ));
                    }
                    if captives.is_empty() {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::NoChange {
                                reason: FamilyNoChangeV1::EmptyCaptiveSelection,
                            },
                        });
                    }
                    if let Err(err) = validate_captive_slice(
                        &captives,
                        self.document_revision,
                        None,
                        Some(correlation),
                    ) {
                        return match err.code {
                            ErrorCodeV1::CageAsCaptive
                            | ErrorCodeV1::TrimmedOrSolidCaptive
                            | ErrorCodeV1::MissingRest
                            | ErrorCodeV1::DuplicateCaptive
                            | ErrorCodeV1::InvalidRecipe
                            | ErrorCodeV1::UnsupportedRoute => {
                                Ok(self.refuse_terminal(correlation, err))
                            }
                            _ => Err(err),
                        };
                    }
                    self.captives = captives;
                    if self.controller == ControllerModeV1::BoundingBox {
                        self.enter_service_admission(correlation)
                    } else {
                        self.stage = initial_controller_stage(self.controller);
                        Ok(self.await_input_step(correlation))
                    }
                }
                ParsedInputV1::ControllerPoint(point) | ParsedInputV1::Point(point) => {
                    self.handle_point_pick(correlation, point)
                }
                ParsedInputV1::BoxHeight(height) | ParsedInputV1::Scalar(height) => {
                    self.handle_height_input(correlation, height)
                }
            }
        }

        fn handle_point_pick(
            &mut self,
            correlation: CorrelationV1,
            point: Point3,
        ) -> Result<StepV1, ErrorV1> {
            match self.stage {
                PromptStageV1::SelectCaptives => Ok(self.retry_step(
                    correlation,
                    make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::Captives,
                        "CageEdit: select captive objects before picking controller points",
                        true,
                    ),
                )),
                PromptStageV1::StartOfLine => {
                    self.controller_points.push(point);
                    self.stage = PromptStageV1::EndOfLine;
                    Ok(self.await_input_step(correlation))
                }
                PromptStageV1::EndOfLine => {
                    let Some(&start) = self.controller_points.first() else {
                        return Ok(self.retry_step(
                            correlation,
                            make_error(
                                ErrorCodeV1::InvalidParameterShape,
                                Some(correlation),
                                FamilyFieldV1::ControllerPoint,
                                "CageEdit: Line start point is missing",
                                true,
                            ),
                        ));
                    };
                    if Cage::from_line(
                        start,
                        point,
                        self.degrees[0] as usize,
                        self.counts[0] as usize,
                    )
                    .is_none()
                    {
                        return Ok(self.retry_step(
                            correlation,
                            make_error(
                                ErrorCodeV1::InvalidParameterShape,
                                Some(correlation),
                                FamilyFieldV1::ControllerPoint,
                                "CageEdit: Line controller requires two distinct points",
                                true,
                            ),
                        ));
                    }
                    self.controller_points.push(point);
                    self.enter_service_admission(correlation)
                }
                PromptStageV1::FirstCornerOfRectangle => {
                    self.controller_points.push(point);
                    self.stage = PromptStageV1::OtherCornerOfRectangle;
                    Ok(self.await_input_step(correlation))
                }
                PromptStageV1::OtherCornerOfRectangle => {
                    let Some(&c1) = self.controller_points.first() else {
                        return Ok(self.retry_step(
                            correlation,
                            make_error(
                                ErrorCodeV1::InvalidParameterShape,
                                Some(correlation),
                                FamilyFieldV1::ControllerPoint,
                                "CageEdit: Rectangle first corner is missing",
                                true,
                            ),
                        ));
                    };
                    if Cage::from_rectangle(
                        c1,
                        point,
                        self.cplane.axes_3x3(),
                        [self.degrees[0] as usize, self.degrees[1] as usize],
                        [self.counts[0] as usize, self.counts[1] as usize],
                    )
                    .is_none()
                    {
                        return Ok(self.retry_step(
                            correlation,
                            make_error(
                                ErrorCodeV1::InvalidParameterShape,
                                Some(correlation),
                                FamilyFieldV1::ControllerPoint,
                                "CageEdit: Rectangle controller requires two corners with nonzero width and length",
                                true,
                            ),
                        ));
                    }
                    self.controller_points.push(point);
                    self.enter_service_admission(correlation)
                }
                PromptStageV1::FirstCornerOfBoxBase => {
                    self.controller_points.push(point);
                    self.stage = PromptStageV1::OtherCornerOfBoxBase;
                    Ok(self.await_input_step(correlation))
                }
                PromptStageV1::OtherCornerOfBoxBase => {
                    let Some(&c1) = self.controller_points.first() else {
                        return Ok(self.retry_step(
                            correlation,
                            make_error(
                                ErrorCodeV1::InvalidParameterShape,
                                Some(correlation),
                                FamilyFieldV1::ControllerPoint,
                                "CageEdit: Box first corner is missing",
                                true,
                            ),
                        ));
                    };
                    if Cage::from_rectangle(
                        c1,
                        point,
                        self.cplane.axes_3x3(),
                        [self.degrees[0] as usize, self.degrees[1] as usize],
                        [self.counts[0] as usize, self.counts[1] as usize],
                    )
                    .is_none()
                    {
                        return Ok(self.retry_step(
                            correlation,
                            make_error(
                                ErrorCodeV1::InvalidParameterShape,
                                Some(correlation),
                                FamilyFieldV1::ControllerPoint,
                                "CageEdit: Box controller requires two base corners with nonzero width and length",
                                true,
                            ),
                        ));
                    }
                    self.controller_points.push(point);
                    self.stage = PromptStageV1::BoxHeight;
                    Ok(self.await_input_step(correlation))
                }
                PromptStageV1::BoxHeight => {
                    let Some(&base) = self.controller_points.first() else {
                        return Ok(self.retry_step(
                            correlation,
                            make_error(
                                ErrorCodeV1::InvalidParameterShape,
                                Some(correlation),
                                FamilyFieldV1::BoxHeight,
                                "CageEdit: Box base corners are missing",
                                true,
                            ),
                        ));
                    };
                    let z = self.cplane.z_axis;
                    let height = (point[0] - base[0]) * z[0]
                        + (point[1] - base[1]) * z[1]
                        + (point[2] - base[2]) * z[2];
                    if !height.is_finite() {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::BoxHeight,
                            "CageEdit: projected Box height is non-finite",
                            false,
                        ));
                    }
                    self.handle_height_input(correlation, height)
                }
            }
        }

        fn handle_height_input(
            &mut self,
            correlation: CorrelationV1,
            height: f64,
        ) -> Result<StepV1, ErrorV1> {
            if self.stage != PromptStageV1::BoxHeight {
                return Ok(self.retry_step(
                    correlation,
                    make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::BoxHeight,
                        "CageEdit: Box height is only accepted at Height prompt",
                        true,
                    ),
                ));
            }
            let (Some(&c1), Some(&c2)) = (
                self.controller_points.first(),
                self.controller_points.get(1),
            ) else {
                return Ok(self.retry_step(
                    correlation,
                    make_error(
                        ErrorCodeV1::InvalidParameterShape,
                        Some(correlation),
                        FamilyFieldV1::BoxHeight,
                        "CageEdit: Box base corners are required before height",
                        true,
                    ),
                ));
            };
            if Cage::from_box(
                c1,
                c2,
                height,
                self.cplane.axes_3x3(),
                [
                    self.degrees[0] as usize,
                    self.degrees[1] as usize,
                    self.degrees[2] as usize,
                ],
                [
                    self.counts[0] as usize,
                    self.counts[1] as usize,
                    self.counts[2] as usize,
                ],
            )
            .is_none()
            {
                return Ok(self.retry_step(
                    correlation,
                    make_error(
                        ErrorCodeV1::InvalidParameterShape,
                        Some(correlation),
                        FamilyFieldV1::BoxHeight,
                        "CageEdit: Box controller requires a nonzero height",
                        true,
                    ),
                ));
            }
            self.box_height = Some(height);
            self.enter_service_admission(correlation)
        }

        fn handle_service_reply(
            &mut self,
            correlation: CorrelationV1,
            reply: ServiceReplyV1,
        ) -> Result<StepV1, ErrorV1> {
            if self.phase != Phase::AwaitService {
                return Err(make_error(
                    ErrorCodeV1::UnexpectedService,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "CageEdit: unsolicited service reply when no request is pending",
                    false,
                ));
            }
            let Some(pending) = self.pending.as_ref() else {
                return Err(make_error(
                    ErrorCodeV1::UnexpectedService,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "CageEdit: missing pending service state",
                    false,
                ));
            };
            if reply.correlation.base_revision != pending.correlation.base_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    format!(
                        "CageEdit: service reply base_revision {} does not match pending revision {}",
                        reply.correlation.base_revision, pending.correlation.base_revision
                    ),
                    false,
                ));
            }
            if reply.correlation.session_id != pending.correlation.session_id
                || reply.correlation.document_id != pending.correlation.document_id
                || reply.correlation.service_request_id != pending.correlation.service_request_id
                || reply.correlation.kind != pending.correlation.kind
            {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "CageEdit: service reply correlation does not match pending request",
                    false,
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal(named) => {
                    if let Some(err_corr) = &named.error.correlation {
                        if err_corr.session_id != self.session_id
                            || err_corr.document_id != self.document_id
                            || err_corr.document_revision != self.document_revision
                        {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "CageEdit: named refusal correlation does not match session",
                                false,
                            ));
                        }
                    }
                    Ok(self.refuse_terminal(correlation, named.error))
                }
                FamilyServiceResultV1::CageAdmissionResolved {
                    origin,
                    axes,
                    normalized_counts,
                    normalized_degrees,
                    exact_captive_refs,
                    recipe_valid,
                } => {
                    if !recipe_valid {
                        return Ok(self.refuse_terminal(
                            correlation,
                            make_error(
                                ErrorCodeV1::InvalidRecipe,
                                Some(correlation),
                                FamilyFieldV1::Recipe,
                                "CageEdit: exact service rejected cage/captive recipe capability",
                                false,
                            ),
                        ));
                    }

                    if exact_captive_refs.len() != pending.captives.len() {
                        return Err(make_error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(correlation),
                            FamilyFieldV1::ServiceReply,
                            "CageEdit: resolved captive count does not match pending request",
                            false,
                        ));
                    }

                    for (req_cap, res_cap) in pending.captives.iter().zip(exact_captive_refs.iter())
                    {
                        if res_cap.operand != req_cap.operand {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "CageEdit: resolved captive operand does not match pending request",
                                false,
                            ));
                        }
                        if res_cap.rest != req_cap.rest {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(correlation),
                                FamilyFieldV1::Rest,
                                "CageEdit: resolved captive rest payload does not preserve requested bytes",
                                false,
                            ));
                        }
                        if req_cap.recipe_ref.as_deref() != Some(res_cap.recipe_ref.as_slice())
                            || res_cap.recipe_ref.is_empty()
                        {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(correlation),
                                FamilyFieldV1::Recipe,
                                "CageEdit: resolved captive recipe_ref does not match pending request",
                                false,
                            ));
                        }
                        if res_cap.exact_ref.geometry_kind != GeometryKindV1::Surface
                            || !authority_supports_surface(res_cap.exact_ref.authority)
                            || res_cap.exact_ref.token.is_empty()
                        {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "CageEdit: exact captive reference is not a valid exact surface",
                                false,
                            ));
                        }
                        if !res_cap.exact_ref.recipe_valid {
                            return Ok(self.refuse_terminal(
                                correlation,
                                make_error(
                                    ErrorCodeV1::InvalidRecipe,
                                    Some(correlation),
                                    FamilyFieldV1::Recipe,
                                    "CageEdit: captive exact surface recipe is invalid",
                                    false,
                                ),
                            ));
                        }
                    }

                    if validate_resolved_cage(
                        pending.controller,
                        origin,
                        axes,
                        normalized_degrees,
                        normalized_counts,
                        Some(correlation),
                    )
                    .is_err()
                    {
                        return Err(make_error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(correlation),
                            FamilyFieldV1::Frame,
                            "CageEdit: service reply returned an invalid cage frame or parameter shape",
                            false,
                        ));
                    }

                    if !controller_frame_matches_pending(
                        pending,
                        self.cplane,
                        origin,
                        axes,
                        normalized_degrees,
                        normalized_counts,
                    ) {
                        return Err(make_error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(correlation),
                            FamilyFieldV1::Frame,
                            "CageEdit: resolved frame or normalized shape disagrees with pure_core::cage constructor",
                            false,
                        ));
                    }

                    let expected_operands: Vec<OperandRefV1> =
                        pending.captives.iter().map(|c| c.operand).collect();
                    let captives: Vec<CaptiveBindingV1> = exact_captive_refs
                        .into_iter()
                        .map(|c| CaptiveBindingV1 {
                            id: c.operand.object_id,
                            rest: c.rest,
                            recipe_ref: c.recipe_ref,
                        })
                        .collect();

                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands,
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::CageBinding {
                            controller: pending.controller,
                            origin,
                            axes,
                            degrees: normalized_degrees.to_vec(),
                            counts: normalized_counts.to_vec(),
                            captives,
                            producer: CageProducerV1::LimitedStructurePreserving,
                        },
                    };
                    plan.validate()?;

                    self.last_request_id = correlation.request_id;
                    self.pending = None;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Ready { plan },
                    })
                }
            }
        }
    }

    // -- Helpers -------------------------------------------------------------

    fn initial_controller_stage(controller: ControllerModeV1) -> PromptStageV1 {
        match controller {
            ControllerModeV1::BoundingBox => PromptStageV1::SelectCaptives,
            ControllerModeV1::Line => PromptStageV1::StartOfLine,
            ControllerModeV1::Rectangle => PromptStageV1::FirstCornerOfRectangle,
            ControllerModeV1::Box => PromptStageV1::FirstCornerOfBoxBase,
        }
    }

    fn active_options_for(
        controller: ControllerModeV1,
        counts: [u32; 3],
        degrees: [u32; 3],
    ) -> Vec<ActiveParameterOptionV1> {
        let mut out = Vec::new();
        for &axis in controller.active_axes() {
            match axis {
                AxisV1::X => out.push(ActiveParameterOptionV1::PointCountX(counts[0])),
                AxisV1::Y => out.push(ActiveParameterOptionV1::PointCountY(counts[1])),
                AxisV1::Z => out.push(ActiveParameterOptionV1::PointCountZ(counts[2])),
            }
        }
        for &axis in controller.active_axes() {
            match axis {
                AxisV1::X => out.push(ActiveParameterOptionV1::DegreeX(degrees[0])),
                AxisV1::Y => out.push(ActiveParameterOptionV1::DegreeY(degrees[1])),
                AxisV1::Z => out.push(ActiveParameterOptionV1::DegreeZ(degrees[2])),
            }
        }
        out
    }

    const fn is_nil_id(id: ObjectIdV1) -> bool {
        matches!(id, NIL_ID)
    }

    const fn authority_supports_surface(authority: ExactAuthorityV1) -> bool {
        matches!(
            authority,
            ExactAuthorityV1::OcctMasterWithRecipe
                | ExactAuthorityV1::ExactNurbsWithRecipe
                | ExactAuthorityV1::ExactPlanarWithRecipe
        )
    }

    fn make_error(
        code: ErrorCodeV1,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
        diagnostic: impl Into<String>,
        retryable: bool,
    ) -> ErrorV1 {
        ErrorV1 {
            schema_version: SCHEMA_VERSION_V1,
            code,
            correlation,
            field,
            diagnostic: diagnostic.into(),
            retryable,
        }
    }

    fn checked_sum(corr: Option<CorrelationV1>, terms: &[usize]) -> Result<usize, ErrorV1> {
        let mut acc = 0usize;
        for &t in terms {
            acc = acc.checked_add(t).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Input,
                    "CageEdit: record count overflows usize",
                    false,
                )
            })?;
        }
        Ok(acc)
    }

    fn count_operand_records(
        operands: &[OperandRefV1],
        corr: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let mut total = 0usize;
        for op in operands {
            total = total.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Operands,
                    "CageEdit: operand record count overflows",
                    false,
                )
            })?;
            if op.component.is_some() {
                total = total.checked_add(1).ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Operands,
                        "CageEdit: component record count overflows",
                        false,
                    )
                })?;
            }
        }
        Ok(total)
    }

    fn count_captive_records(captives: &[CaptiveFactV1]) -> Option<usize> {
        let mut total = 0usize;
        for cap in captives {
            total = total.checked_add(1)?;
            if cap.operand.component.is_some() {
                total = total.checked_add(1)?;
            }
            if let Some(net) = &cap.surface_net {
                total = total
                    .checked_add(net.knots_u.len())?
                    .checked_add(net.knots_v.len())?
                    .checked_add(net.control_points.len())?
                    .checked_add(net.weights.len())?;
            }
        }
        Some(total)
    }

    fn payload_of_captives(captives: &[CaptiveFactV1]) -> Option<usize> {
        let mut total = 0usize;
        for cap in captives {
            total = total.checked_add(cap.rest.len())?;
            if let Some(recipe) = &cap.recipe_ref {
                total = total.checked_add(recipe.len())?;
            }
        }
        Some(total)
    }

    fn count_exact_captive_records(captives: &[ExactCaptiveRefV1]) -> Option<usize> {
        let mut total = 0usize;
        for cap in captives {
            total = total.checked_add(1)?;
            if cap.operand.component.is_some() {
                total = total.checked_add(1)?;
            }
        }
        Some(total)
    }

    fn payload_of_exact_captives(captives: &[ExactCaptiveRefV1]) -> Option<usize> {
        let mut total = 0usize;
        for cap in captives {
            total = total
                .checked_add(cap.rest.len())?
                .checked_add(cap.recipe_ref.len())?
                .checked_add(cap.exact_ref.token.len())?;
        }
        Some(total)
    }

    fn validate_finite_scalar(
        value: f64,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if !value.is_finite() {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                corr,
                field,
                "CageEdit: scalar value must be finite",
                false,
            ));
        }
        Ok(())
    }

    fn validate_finite_point(
        point: Point3,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if !point.iter().all(|c| c.is_finite()) {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                corr,
                field,
                "CageEdit: coordinate triple must be finite",
                false,
            ));
        }
        Ok(())
    }

    fn validate_frame(frame: &CPlaneFrameV1, corr: Option<CorrelationV1>) -> Result<(), ErrorV1> {
        validate_finite_point(frame.origin, corr, FamilyFieldV1::Frame)?;
        for axis in [frame.x_axis, frame.y_axis, frame.z_axis] {
            validate_finite_point(axis, corr, FamilyFieldV1::Frame)?;
            if axis == [0.0; 3] {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Frame,
                    "CageEdit: construction-plane axes must be nonzero",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_operands(
        operands: &[OperandRefV1],
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        for op in operands {
            if is_nil_id(op.object_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "CageEdit: operand object_id must be non-nil",
                    false,
                ));
            }
            if let Some(comp) = &op.component {
                if is_nil_id(comp.owner_id) || comp.owner_id != op.object_id {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Operands,
                        "CageEdit: component owner_id must be non-nil and match operand object_id",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn check_operand_revisions(
        operands: &[OperandRefV1],
        expected_rev: u64,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        for op in operands {
            if op.revision != expected_rev {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    corr,
                    FamilyFieldV1::Operands,
                    format!(
                        "CageEdit: operand revision {} does not match document revision {}",
                        op.revision, expected_rev
                    ),
                    false,
                ));
            }
            if let Some(comp) = &op.component {
                if comp.revision != op.revision {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Operands,
                        "CageEdit: component revision does not match operand revision",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_parameter_arrays(
        controller: ControllerModeV1,
        counts: [u32; 3],
        degrees: [u32; 3],
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        for &c in &counts {
            if c > MAX_CAGE_POINT_COUNT {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Counts,
                    format!(
                        "CageEdit: PointCount {c} exceeds implementation limit {MAX_CAGE_POINT_COUNT}"
                    ),
                    false,
                ));
            }
        }
        for &d in &degrees {
            if d > MAX_CAGE_DEGREE {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Degrees,
                    format!("CageEdit: Degree {d} exceeds implementation limit {MAX_CAGE_DEGREE}"),
                    false,
                ));
            }
        }
        for &axis in controller.active_axes() {
            let idx = axis.index();
            if counts[idx] < MIN_CAGE_POINT_COUNT {
                return Err(make_error(
                    ErrorCodeV1::InvalidParameterShape,
                    corr,
                    FamilyFieldV1::Counts,
                    format!(
                        "CageEdit: PointCount{} must be at least {MIN_CAGE_POINT_COUNT}",
                        axis.suffix()
                    ),
                    false,
                ));
            }
            if degrees[idx] < MIN_CAGE_DEGREE {
                return Err(make_error(
                    ErrorCodeV1::InvalidParameterShape,
                    corr,
                    FamilyFieldV1::Degrees,
                    format!(
                        "CageEdit: Degree{} must be at least {MIN_CAGE_DEGREE}",
                        axis.suffix()
                    ),
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_surface_net(
        net: &SurfaceControlNetV1,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        for &k in net.knots_u.iter().chain(&net.knots_v) {
            validate_finite_scalar(k, corr, FamilyFieldV1::Captives)?;
        }
        for pt in &net.control_points {
            validate_finite_point(*pt, corr, FamilyFieldV1::Captives)?;
        }
        for &w in &net.weights {
            validate_finite_scalar(w, corr, FamilyFieldV1::Captives)?;
            if w <= 0.0 {
                return Err(make_error(
                    ErrorCodeV1::InvalidParameterShape,
                    corr,
                    FamilyFieldV1::Captives,
                    "CageEdit: surface control-point weights must be positive",
                    false,
                ));
            }
        }
        if net.degrees[0] < 1
            || net.degrees[1] < 1
            || net.control_points.is_empty()
            || net.control_points.len() != net.weights.len()
        {
            return Err(make_error(
                ErrorCodeV1::InvalidParameterShape,
                corr,
                FamilyFieldV1::Captives,
                "CageEdit: invalid NURBS surface control-net shape",
                false,
            ));
        }
        Ok(())
    }

    fn validate_captive_slice(
        captives: &[CaptiveFactV1],
        expected_revision: u64,
        expected_operands: Option<&[OperandRefV1]>,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if captives.is_empty() {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                corr,
                FamilyFieldV1::Captives,
                "CageEdit: select the objects to edit",
                false,
            ));
        }
        let mut seen_ids = BTreeSet::new();
        for cap in captives {
            if is_nil_id(cap.operand.object_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Captives,
                    "CageEdit: captive object_id must be non-nil",
                    false,
                ));
            }
            if cap.operand.component.is_some() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Captives,
                    "CageEdit: sub-object component captives are not supported",
                    false,
                ));
            }
            if cap.operand.revision != expected_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    corr,
                    FamilyFieldV1::Captives,
                    format!(
                        "CageEdit: captive revision {} does not match document revision {}",
                        cap.operand.revision, expected_revision
                    ),
                    false,
                ));
            }
            if !seen_ids.insert(cap.operand.object_id) {
                return Err(make_error(
                    ErrorCodeV1::DuplicateCaptive,
                    corr,
                    FamilyFieldV1::Captives,
                    "CageEdit: duplicate captive object ID",
                    false,
                ));
            }
            if cap.is_controller {
                return Err(make_error(
                    ErrorCodeV1::CageAsCaptive,
                    corr,
                    FamilyFieldV1::Captives,
                    "CageEdit: selected captive is itself a cage",
                    false,
                ));
            }
            if cap.trimmed
                || cap.is_solid
                || matches!(
                    cap.kind,
                    CaptiveKindV1::TrimmedSurface
                        | CaptiveKindV1::Polysurface
                        | CaptiveKindV1::Solid
                )
            {
                return Err(make_error(
                    ErrorCodeV1::TrimmedOrSolidCaptive,
                    corr,
                    FamilyFieldV1::Captives,
                    "CageEdit: deforming a trimmed surface, polysurface or solid with a cage is not implemented yet",
                    false,
                ));
            }
            if cap.kind != CaptiveKindV1::UntrimmedSurface {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Captives,
                    "CageEditSurface: only untrimmed exact surfaces are admitted; curve/point/mesh captives are excluded",
                    false,
                ));
            }
            if cap.rest.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::MissingRest,
                    corr,
                    FamilyFieldV1::Rest,
                    "CageEdit: captive exact rest geometry is empty",
                    false,
                ));
            }
            match &cap.recipe_ref {
                Some(recipe) if !recipe.is_empty() => {}
                _ => {
                    return Err(make_error(
                        ErrorCodeV1::InvalidRecipe,
                        corr,
                        FamilyFieldV1::Recipe,
                        "CageEdit: captive lacks a valid exact recipe reference",
                        false,
                    ));
                }
            }
            if let Some(net) = &cap.surface_net {
                validate_surface_net(net, corr)?;
            }
        }
        if let Some(operands) = expected_operands {
            if !operands.is_empty() {
                let operand_ids: BTreeSet<ObjectIdV1> =
                    operands.iter().map(|o| o.object_id).collect();
                if operand_ids != seen_ids {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Operands,
                        "CageEdit: preselected captives do not match input operands",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_resolved_cage(
        controller: ControllerModeV1,
        origin: Point3,
        axes: [Point3; 3],
        degrees: [u32; 3],
        counts: [u32; 3],
        corr: Option<CorrelationV1>,
    ) -> Result<Cage, ErrorV1> {
        let Some(cage) = Cage::new(
            origin,
            axes,
            [
                degrees[0] as usize,
                degrees[1] as usize,
                degrees[2] as usize,
            ],
            [counts[0] as usize, counts[1] as usize, counts[2] as usize],
        ) else {
            return Err(make_error(
                ErrorCodeV1::InvalidParameterShape,
                corr,
                FamilyFieldV1::Frame,
                "CageEdit: cage frame or degree/count pair rejected by pure_core::cage::Cage::new",
                false,
            ));
        };
        if cage.point_count() <= 1 {
            return Err(make_error(
                ErrorCodeV1::InvalidParameterShape,
                corr,
                FamilyFieldV1::Counts,
                "CageEdit: cage must have more than one control point",
                false,
            ));
        }
        let shape_ok = match controller {
            ControllerModeV1::BoundingBox => true,
            ControllerModeV1::Line => {
                counts[0] >= MIN_CAGE_POINT_COUNT
                    && degrees[0] >= MIN_CAGE_DEGREE
                    && counts[1] == 1
                    && counts[2] == 1
                    && degrees[1] == 0
                    && degrees[2] == 0
            }
            ControllerModeV1::Rectangle => {
                counts[0] >= MIN_CAGE_POINT_COUNT
                    && counts[1] >= MIN_CAGE_POINT_COUNT
                    && degrees[0] >= MIN_CAGE_DEGREE
                    && degrees[1] >= MIN_CAGE_DEGREE
                    && counts[2] == 1
                    && degrees[2] == 0
            }
            ControllerModeV1::Box => {
                counts.iter().all(|&c| c >= MIN_CAGE_POINT_COUNT)
                    && degrees.iter().all(|&d| d >= MIN_CAGE_DEGREE)
            }
        };
        if !shape_ok {
            return Err(make_error(
                ErrorCodeV1::InvalidParameterShape,
                corr,
                FamilyFieldV1::Counts,
                "CageEdit: normalized cage counts/degrees do not match controller dimension",
                false,
            ));
        }
        Ok(cage)
    }

    fn controller_frame_matches_pending(
        pending: &PendingService,
        cplane: CPlaneFrameV1,
        origin: Point3,
        axes: [Point3; 3],
        normalized_degrees: [u32; 3],
        normalized_counts: [u32; 3],
    ) -> bool {
        let expected = match pending.controller {
            ControllerModeV1::BoundingBox => return true,
            ControllerModeV1::Line => {
                let (Some(&p0), Some(&p1)) = (
                    pending.controller_points.first(),
                    pending.controller_points.get(1),
                ) else {
                    return false;
                };
                Cage::from_line(
                    p0,
                    p1,
                    pending.degrees[0] as usize,
                    pending.counts[0] as usize,
                )
            }
            ControllerModeV1::Rectangle => {
                let (Some(&p0), Some(&p1)) = (
                    pending.controller_points.first(),
                    pending.controller_points.get(1),
                ) else {
                    return false;
                };
                Cage::from_rectangle(
                    p0,
                    p1,
                    cplane.axes_3x3(),
                    [pending.degrees[0] as usize, pending.degrees[1] as usize],
                    [pending.counts[0] as usize, pending.counts[1] as usize],
                )
            }
            ControllerModeV1::Box => {
                let (Some(&p0), Some(&p1), Some(h)) = (
                    pending.controller_points.first(),
                    pending.controller_points.get(1),
                    pending.height,
                ) else {
                    return false;
                };
                Cage::from_box(
                    p0,
                    p1,
                    h,
                    cplane.axes_3x3(),
                    [
                        pending.degrees[0] as usize,
                        pending.degrees[1] as usize,
                        pending.degrees[2] as usize,
                    ],
                    [
                        pending.counts[0] as usize,
                        pending.counts[1] as usize,
                        pending.counts[2] as usize,
                    ],
                )
            }
        };
        let Some(expected) = expected else {
            return false;
        };
        let counts_ok = expected
            .counts
            .iter()
            .zip(normalized_counts.iter())
            .all(|(&a, &b)| a == b as usize);
        let degrees_ok = expected
            .degrees
            .iter()
            .zip(normalized_degrees.iter())
            .all(|(&a, &b)| a == b as usize);
        let origin_ok = expected
            .origin
            .iter()
            .zip(origin.iter())
            .all(|(&a, &b)| (a - b).abs() <= FRAME_TOLERANCE);
        let axes_ok = expected
            .axes
            .iter()
            .flatten()
            .zip(axes.iter().flatten())
            .all(|(&a, &b)| (a - b).abs() <= FRAME_TOLERANCE);
        counts_ok && degrees_ok && origin_ok && axes_ok
    }

    fn validate_service_correlation_identity(corr: &ServiceCorrelationV1) -> Result<(), ErrorV1> {
        if corr.session_id == 0 || corr.service_request_id == 0 || is_nil_id(corr.document_id) {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                None,
                FamilyFieldV1::ServiceReply,
                "CageEdit: service correlation requires nonzero session_id, nonzero service_request_id, and nonnil document_id",
                false,
            ));
        }
        Ok(())
    }

    fn validate_error_envelope(error: &ErrorV1) -> Result<(), ErrorV1> {
        if error.schema_version != SCHEMA_VERSION_V1 {
            return Err(make_error(
                ErrorCodeV1::UnsupportedVersion,
                error.correlation,
                FamilyFieldV1::SchemaVersion,
                format!(
                    "CageEdit: unsupported nested ErrorV1 schema_version {}; expected {}",
                    error.schema_version, SCHEMA_VERSION_V1
                ),
                false,
            ));
        }
        if error.diagnostic.len() > MAX_TEXT_BYTES_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                error.correlation,
                FamilyFieldV1::Input,
                "CageEdit: error diagnostic exceeds V1 text limit",
                false,
            ));
        }
        Ok(())
    }

    fn validate_service_reply_envelope(
        reply: &ServiceReplyV1,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if reply.schema_version != SCHEMA_VERSION_V1 {
            return Err(make_error(
                ErrorCodeV1::UnsupportedVersion,
                corr,
                FamilyFieldV1::SchemaVersion,
                format!(
                    "CageEdit: unsupported ServiceReplyV1 schema_version {}; expected {}",
                    reply.schema_version, SCHEMA_VERSION_V1
                ),
                false,
            ));
        }
        reply.validate()
    }

    fn validate_event_value(
        value: &EventValueV1,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        match value {
            EventValueV1::ServiceReply(reply) => validate_service_reply_envelope(reply, corr),
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::ControllerMode(_)
                | ParsedInputV1::UnsupportedOption(_) => Ok(()),
                ParsedInputV1::Point(p) | ParsedInputV1::ControllerPoint(p) => {
                    validate_finite_point(*p, corr, FamilyFieldV1::ControllerPoint)
                }
                ParsedInputV1::Scalar(v) | ParsedInputV1::BoxHeight(v) => {
                    validate_finite_scalar(*v, corr, FamilyFieldV1::BoxHeight)
                }
                ParsedInputV1::ActiveAxisPointCount { count, .. } => {
                    validate_finite_scalar(*count, corr, FamilyFieldV1::Counts)?;
                    if *count > f64::from(MAX_CAGE_POINT_COUNT) {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Counts,
                            format!(
                                "CageEdit: PointCount {count} exceeds implementation limit {MAX_CAGE_POINT_COUNT}"
                            ),
                            false,
                        ));
                    }
                    Ok(())
                }
                ParsedInputV1::ActiveAxisDegree { degree, .. } => {
                    validate_finite_scalar(*degree, corr, FamilyFieldV1::Degrees)?;
                    if *degree > f64::from(MAX_CAGE_DEGREE) {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Degrees,
                            format!(
                                "CageEdit: Degree {degree} exceeds implementation limit {MAX_CAGE_DEGREE}"
                            ),
                            false,
                        ));
                    }
                    Ok(())
                }
                ParsedInputV1::Text(text) => {
                    if text.len() > MAX_TEXT_BYTES_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Input,
                            format!(
                                "CageEdit: text field exceeds V1 limit {MAX_TEXT_BYTES_V1} bytes"
                            ),
                            false,
                        ));
                    }
                    Ok(())
                }
                ParsedInputV1::Select(operands) => {
                    let records = count_operand_records(operands, corr)?;
                    if records > MAX_RECORDS_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Operands,
                            format!(
                                "CageEdit: selection record count {records} exceeds V1 limit {MAX_RECORDS_V1}"
                            ),
                            false,
                        ));
                    }
                    validate_operands(operands, corr)
                }
                ParsedInputV1::CaptiveSelection(captives) => {
                    let records = count_captive_records(captives).ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Captives,
                            "CageEdit: captive record count overflows",
                            false,
                        )
                    })?;
                    if records > MAX_RECORDS_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Captives,
                            format!(
                                "CageEdit: captive record count {records} exceeds V1 limit {MAX_RECORDS_V1}"
                            ),
                            false,
                        ));
                    }
                    let payload = payload_of_captives(captives).ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Rest,
                            "CageEdit: captive payload size overflows",
                            false,
                        )
                    })?;
                    if payload > MAX_PAYLOAD_BYTES_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Rest,
                            format!(
                                "CageEdit: captive payload size {payload} exceeds V1 limit {MAX_PAYLOAD_BYTES_V1}"
                            ),
                            false,
                        ));
                    }
                    for cap in captives {
                        if let Some(net) = &cap.surface_net {
                            validate_surface_net(net, corr)?;
                        }
                    }
                    Ok(())
                }
            },
        }
    }
}
