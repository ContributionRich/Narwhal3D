//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `DimRadius` command-state and request planning (#960).
//!
//! This module implements the Rust-only V1 `Session::begin` / `Session::feed`
//! state machine for `DimRadius` following the `other_commands/tube.rs`
//! pattern. It performs exact radial measurement and formatting via
//! `narwhal_pure_core::dim_radius` and `narwhal_pure_core::unitformat`, without
//! touching Python, host pointers, or live document mutation.
//!
//! # State machine
//!
//! ```text
//! SelectCurve -> (optional AwaitService) -> DimLocation -> Ready
//! ```
//!
//! - Prompt 1 (`SelectCurve`): select a circle, circular arc, or exact circular
//!   edge of a solid. Non-circular curves are refused cleanly with a retryable
//!   diagnostic naming the curve/object, never silently approximated.
//! - Prompt 2 (`DimLocation`): pick the dimension line / text location.
//! - Options (`AnnotationStyle`, `PointOnCurve`, `ClearPointOnCurve`): accepted
//!   at either prompt and persisted in session state.
//! - `Cancel` or `Enter` at any live prompt closes the session with
//!   `HistoryIntentV1::NoNewRecord` and leaves the document unchanged.
//! - Completion emits one `PlanV1` with
//!   `HistoryIntentV1::ExistingSingleRecordOnApply` (one Undo step).

pub mod v1 {
    //! Versioned family-local `DimRadius` V1 session API.

    use narwhal_pure_core::dim_radius::{
        build_dim_radius, extract_circle, resolve_point_on_curve, AnnotationStyle, DimRadiusError,
        ExactRadiusSource, ExtractedCircle,
    };

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/leader lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate text/blob/token payload bytes.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    /// A world point in model units.
    pub type Point3 = [f64; 3];

    /// A stable 16-byte object identity. The all-zero value is never an identity.
    pub type ObjectIdV1 = [u8; 16];

    /// Which sub-object of an owner a component reference names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// A typed sub-object reference: owner identity, kind, occurrence, and revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// An object (or one component of it) at an exact revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// A captured construction plane.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    impl CPlaneFrameV1 {
        /// The default construction plane used when the host reports none.
        pub const WORLD_TOP: Self = Self {
            origin: [0.0; 3],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };

        /// True when every supplied coordinate is finite.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }
    }

    /// Session-local identity for one event.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Typed error alternatives for `DimRadius`.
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
        NonCircularCurve,
        InvalidRadius,
        InvalidCurveData,
        InvalidStyle,
        PointOnCurveDegenerate,
        InvalidSelection,
    }

    /// Which typed field an error concerns.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        SessionId,
        RequestId,
        DocumentId,
        DocumentRevision,
        CurveSelection,
        DimLocation,
        PointOnCurve,
        AnnotationStyle,
        Point,
        Scalar,
        CPlane,
        Operand,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        Option,
        Text,
        Selection,
        Plan,
        ConsumeIds,
        HistoryIntent,
        Family,
    }

    /// A typed, bounded error.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ErrorV1 {
        pub schema_version: u32,
        pub code: ErrorCodeV1,
        pub correlation: Option<CorrelationV1>,
        pub field: FamilyFieldV1,
        pub diagnostic: String,
        pub retryable: bool,
    }

    fn valid_correlation(correlation: Option<CorrelationV1>) -> Option<CorrelationV1> {
        correlation.filter(|c| c.session_id != 0 && c.request_id != 0 && c.document_id != [0; 16])
    }

    fn bound_diagnostic(text: &str) -> String {
        if text.len() <= MAX_TEXT_BYTES {
            return text.to_owned();
        }
        let mut end = MAX_TEXT_BYTES.saturating_sub(3);
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...", &text[..end])
    }

    fn bound_named_error_diagnostic(err: &DimRadiusError) -> String {
        match err {
            DimRadiusError::NonCircularCurve {
                object_name,
                reason,
            } => {
                let prefix = "DimRadius: '";
                let suffix = format!("' is not circular ({reason})");
                let overhead = prefix.len() + suffix.len();
                if overhead + object_name.len() <= MAX_TEXT_BYTES {
                    return format!("{prefix}{object_name}{suffix}");
                }
                if overhead >= MAX_TEXT_BYTES {
                    return bound_diagnostic(&err.to_string());
                }
                let budget = MAX_TEXT_BYTES - overhead;
                let mut end = budget.saturating_sub(3);
                while end > 0 && !object_name.is_char_boundary(end) {
                    end -= 1;
                }
                format!("{prefix}{}...{suffix}", &object_name[..end])
            }
            _ => bound_diagnostic(&err.to_string()),
        }
    }

    impl ErrorV1 {
        fn new(
            code: ErrorCodeV1,
            correlation: Option<CorrelationV1>,
            field: FamilyFieldV1,
            diagnostic: &str,
            retryable: bool,
        ) -> Self {
            Self {
                schema_version: SCHEMA_VERSION,
                code,
                correlation: valid_correlation(correlation),
                field,
                diagnostic: bound_diagnostic(diagnostic),
                retryable,
            }
        }

        /// Structural validation of a received error record.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "DimRadius: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "DimRadius: the error diagnostic exceeds the text limit",
                    false,
                ));
            }
            if let Some(correlation) = self.correlation {
                validate_identity(&correlation)?;
            }
            Ok(())
        }
    }

    /// The one operation this family implements.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DimRadiusOperationV1 {
        DimRadius,
    }

    /// Persistent `DimRadius` command options.
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct DimRadiusOptionsV1 {
        pub annotation_style: AnnotationStyle,
        pub point_on_curve: Option<Point3>,
    }

    /// The family half of the initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: DimRadiusOperationV1,
        pub cplane: CPlaneFrameV1,
        pub options: DimRadiusOptionsV1,
    }

    /// The complete initial snapshot. Validated before a session exists.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Options mutable during a `DimRadius` session.
    #[derive(Clone, Debug, PartialEq)]
    pub enum DimRadiusOptionV1 {
        AnnotationStyle(AnnotationStyle),
        PointOnCurve(Point3),
        ClearPointOnCurve,
    }

    /// A resolved curve or analytic master edge candidate supplied by the host
    /// exact-geometry service.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ExactCurveSelectionV1 {
        pub operand: OperandRefV1,
        pub object_name: String,
        pub source: ExactRadiusSource,
    }

    /// A parsed user/host input event.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        SelectCurve(ExactCurveSelectionV1),
        DimLocation(Point3),
        Option(DimRadiusOptionV1),
    }

    /// A typed service refusal.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Exact-geometry service request emitted when an operand ID needs resolution.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        ResolveCircularSource {
            operand: OperandRefV1,
            cplane: CPlaneFrameV1,
        },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ResolveCircularSource { .. } => FamilyServiceKindV1::ResolveCircularSource,
            }
        }
    }

    /// Service result returned by `geometry_core`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        CurveResolved { selection: ExactCurveSelectionV1 },
        NamedRefusal(NamedRefusal),
    }

    /// Which service a correlation names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveCircularSource,
    }

    /// Identity of one outstanding service exchange.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// A bounded service request.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// A bounded service reply.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// The value of one event.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// One bounded event.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Interactive option actions exposed at prompts.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        AnnotationStyle,
        PointOnCurve,
        ClearPointOnCurve,
    }

    /// The prompt an `AwaitInput` step is waiting on.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectCurve,
        DimLocation,
    }

    impl FamilyPromptV1 {
        pub fn text(self) -> &'static str {
            match self {
                Self::SelectCurve => "Select curve or circular edge for radius dimension:",
                Self::DimLocation => "Dimension line location:",
            }
        }
    }

    /// Why an accepted event produced no change.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// The typed outcome of one step.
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

    /// One reply step. Always schema version 1.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// The Undo intent of a session/plan.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// How the planned radial dimension annotation is produced.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DimRadiusProducerV1 {
        ExactRadialDimension,
    }

    /// Operation-specific plan payload for `DimRadius`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        DimRadius {
            object_name: String,
            center: Point3,
            normal: Point3,
            arrow_point: Point3,
            text_location: Point3,
            leader_points: Vec<Point3>,
            radius: f64,
            formatted_text: String,
            annotation_style: AnnotationStyle,
            is_full_circle: bool,
            producer: DimRadiusProducerV1,
        },
    }

    /// An immutable commit plan creating one radial dimension in one Undo step.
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
        /// Structural, version, identity, bound, and family invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "DimRadius: unsupported plan schema version",
                    false,
                ));
            }
            let correlation = Some(self.correlation);
            validate_identity(&self.correlation)?;
            let operands = operand_records(&self.expected_operands).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DimRadius: the plan record count overflows",
                    false,
                )
            })?;
            let leader_len = match &self.family {
                FamilyPlanV1::DimRadius { leader_points, .. } => leader_points.len(),
            };
            let records = operands
                .checked_add(self.consume_ids.len())
                .and_then(|n| n.checked_add(leader_len))
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Plan,
                        "DimRadius: the plan record count overflows",
                        false,
                    )
                })?;
            if records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DimRadius: the plan exceeds the record limit",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::ConsumeIds,
                    "DimRadius: dimensioning must not consume its source operand",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::HistoryIntent,
                    "DimRadius: commit plan requires ExistingSingleRecordOnApply",
                    false,
                ));
            }
            if self.expected_operands.len() != 1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidSelection,
                    correlation,
                    FamilyFieldV1::Operand,
                    "DimRadius: commit plan requires exactly one source operand",
                    false,
                ));
            }
            for operand in &self.expected_operands {
                validate_operand(operand)?;
                validate_radius_operand(operand, correlation)?;
            }
            match &self.family {
                FamilyPlanV1::DimRadius {
                    object_name,
                    center,
                    normal,
                    arrow_point,
                    text_location,
                    leader_points,
                    radius,
                    formatted_text,
                    annotation_style,
                    is_full_circle: _,
                    producer: _,
                } => {
                    if object_name.is_empty() || object_name.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidCurveData,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimRadius: invalid object name in plan",
                            false,
                        ));
                    }
                    if formatted_text.is_empty() || formatted_text.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidStyle,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimRadius: invalid formatted dimension text in plan",
                            false,
                        ));
                    }
                    if !center.iter().all(|v| v.is_finite())
                        || !normal.iter().all(|v| v.is_finite())
                        || !arrow_point.iter().all(|v| v.is_finite())
                        || !text_location.iter().all(|v| v.is_finite())
                        || !radius.is_finite()
                        || leader_points
                            .iter()
                            .any(|pt| !pt.iter().all(|v| v.is_finite()))
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimRadius: the plan contains a non-finite value",
                            false,
                        ));
                    }
                    if *radius <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidRadius,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimRadius: radius must be positive",
                            false,
                        ));
                    }
                    if leader_points.len() < 3
                        || leader_points.first() != Some(center)
                        || leader_points.get(1) != Some(arrow_point)
                        || leader_points.last() != Some(text_location)
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidCurveData,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimRadius: leader must begin at center, pass through arrow point, and end at text location",
                            false,
                        ));
                    }
                    if annotation_style.validate().is_err() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidStyle,
                            correlation,
                            FamilyFieldV1::AnnotationStyle,
                            "DimRadius: annotation style in plan is invalid",
                            false,
                        ));
                    }
                }
            }
            Ok(())
        }
    }

    fn default_actions() -> Vec<ActionV1> {
        vec![
            ActionV1::AnnotationStyle,
            ActionV1::PointOnCurve,
            ActionV1::ClearPointOnCurve,
        ]
    }

    fn validate_identity(correlation: &CorrelationV1) -> Result<(), ErrorV1> {
        if correlation.session_id == 0
            || correlation.request_id == 0
            || correlation.document_id == [0; 16]
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(*correlation),
                FamilyFieldV1::Correlation,
                "DimRadius: the correlation identity is nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operand(operand: &OperandRefV1) -> Result<(), ErrorV1> {
        if operand.object_id == [0; 16] {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                None,
                FamilyFieldV1::Operand,
                "DimRadius: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "DimRadius: a component owner identity is nil",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_radius_operand(
        operand: &OperandRefV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if let Some(component) = &operand.component {
            if component.kind != ComponentKindV1::Edge {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidSelection,
                    correlation,
                    FamilyFieldV1::Operand,
                    "DimRadius: only curves and circular edges can be dimensioned (face and vertex operands are unsupported)",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn operand_records(operands: &[OperandRefV1]) -> Option<usize> {
        let mut records = 0usize;
        for operand in operands {
            records = records.checked_add(1)?;
            if operand.component.is_some() {
                records = records.checked_add(1)?;
            }
        }
        Some(records)
    }

    fn validate_operand_budget(
        operands: &[OperandRefV1],
        correlation: CorrelationV1,
        field: FamilyFieldV1,
        diagnostic: &str,
    ) -> Result<(), ErrorV1> {
        let records = operand_records(operands).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                field,
                diagnostic,
                false,
            )
        })?;
        if records > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                field,
                diagnostic,
                false,
            ));
        }
        Ok(())
    }

    fn validate_finite_point(
        point: Point3,
        correlation: CorrelationV1,
        field: FamilyFieldV1,
        diagnostic: &str,
    ) -> Result<(), ErrorV1> {
        if !point.iter().all(|v| v.is_finite()) {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(correlation),
                field,
                diagnostic,
                false,
            ));
        }
        Ok(())
    }

    fn validate_finite_scalar(
        value: f64,
        correlation: CorrelationV1,
        field: FamilyFieldV1,
        diagnostic: &str,
    ) -> Result<(), ErrorV1> {
        if !value.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(correlation),
                field,
                diagnostic,
                false,
            ));
        }
        Ok(())
    }

    fn validate_source_bounds(
        source: &ExactRadiusSource,
        correlation: CorrelationV1,
    ) -> Result<(), ErrorV1> {
        let check_pt = |pt: Point3, ctx: &str| -> Result<(), ErrorV1> {
            if !pt.iter().all(|v| v.is_finite()) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(correlation),
                    FamilyFieldV1::CurveSelection,
                    ctx,
                    false,
                ));
            }
            Ok(())
        };
        let check_nurbs = |knots: &[f64], cvs: &[f64]| -> Result<(), ErrorV1> {
            if knots.len() > MAX_RECORDS || cvs.len() > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::CurveSelection,
                    "DimRadius: NURBS curve exceeds record limit",
                    false,
                ));
            }
            if knots.iter().any(|v| !v.is_finite()) || cvs.iter().any(|v| !v.is_finite()) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(correlation),
                    FamilyFieldV1::CurveSelection,
                    "DimRadius: NURBS curve contains non-finite values",
                    false,
                ));
            }
            Ok(())
        };
        match source {
            ExactRadiusSource::AnalyticCircle {
                center,
                normal,
                x_axis,
                radius,
            } => {
                check_pt(*center, "DimRadius: circle center is non-finite")?;
                check_pt(*normal, "DimRadius: circle normal is non-finite")?;
                check_pt(*x_axis, "DimRadius: circle x-axis is non-finite")?;
                validate_finite_scalar(
                    *radius,
                    correlation,
                    FamilyFieldV1::CurveSelection,
                    "DimRadius: circle radius is non-finite",
                )?;
            }
            ExactRadiusSource::AnalyticArc {
                center,
                normal,
                x_axis,
                radius,
                start_angle,
                sweep_angle,
            } => {
                check_pt(*center, "DimRadius: arc center is non-finite")?;
                check_pt(*normal, "DimRadius: arc normal is non-finite")?;
                check_pt(*x_axis, "DimRadius: arc x-axis is non-finite")?;
                validate_finite_scalar(
                    *radius,
                    correlation,
                    FamilyFieldV1::CurveSelection,
                    "DimRadius: arc radius is non-finite",
                )?;
                validate_finite_scalar(
                    *start_angle,
                    correlation,
                    FamilyFieldV1::CurveSelection,
                    "DimRadius: arc start angle is non-finite",
                )?;
                validate_finite_scalar(
                    *sweep_angle,
                    correlation,
                    FamilyFieldV1::CurveSelection,
                    "DimRadius: arc sweep angle is non-finite",
                )?;
            }
            ExactRadiusSource::NurbsCurve(data) => {
                check_nurbs(&data.knots, &data.cvs)?;
            }
            ExactRadiusSource::AnalyticMasterEdge {
                master,
                display_proxy,
            } => {
                if let Some(proxy) = display_proxy {
                    if proxy.len() > MAX_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::CurveSelection,
                            "DimRadius: display proxy exceeds record limit",
                            false,
                        ));
                    }
                    for pt in proxy {
                        check_pt(*pt, "DimRadius: display proxy point is non-finite")?;
                    }
                }
                match master {
                    narwhal_pure_core::dim_radius::MasterEdgeKind::CylinderCircle {
                        center,
                        axis,
                        radius,
                    } => {
                        check_pt(*center, "DimRadius: cylinder edge center is non-finite")?;
                        check_pt(*axis, "DimRadius: cylinder edge axis is non-finite")?;
                        validate_finite_scalar(
                            *radius,
                            correlation,
                            FamilyFieldV1::CurveSelection,
                            "DimRadius: cylinder edge radius is non-finite",
                        )?;
                    }
                    narwhal_pure_core::dim_radius::MasterEdgeKind::FilletArc {
                        center,
                        normal,
                        x_axis,
                        radius,
                        start_angle,
                        sweep_angle,
                    } => {
                        check_pt(*center, "DimRadius: fillet center is non-finite")?;
                        check_pt(*normal, "DimRadius: fillet normal is non-finite")?;
                        check_pt(*x_axis, "DimRadius: fillet x-axis is non-finite")?;
                        validate_finite_scalar(
                            *radius,
                            correlation,
                            FamilyFieldV1::CurveSelection,
                            "DimRadius: fillet radius is non-finite",
                        )?;
                        validate_finite_scalar(
                            *start_angle,
                            correlation,
                            FamilyFieldV1::CurveSelection,
                            "DimRadius: fillet start angle is non-finite",
                        )?;
                        validate_finite_scalar(
                            *sweep_angle,
                            correlation,
                            FamilyFieldV1::CurveSelection,
                            "DimRadius: fillet sweep angle is non-finite",
                        )?;
                    }
                    narwhal_pure_core::dim_radius::MasterEdgeKind::ExactNurbs(data) => {
                        check_nurbs(&data.knots, &data.cvs)?;
                    }
                }
            }
        }
        Ok(())
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        SelectCurve,
        DimLocation,
        Service,
        Closed,
    }

    /// One independent `DimRadius` session. Owns its counters, extracted curve,
    /// and persisted options; shares no mutable state across sessions.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        frame: CPlaneFrameV1,
        options: DimRadiusOptionsV1,
        selected_operand: Option<OperandRefV1>,
        selected_name: Option<String>,
        extracted_circle: Option<ExtractedCircle>,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
        history_intent: HistoryIntentV1,
    }

    impl Session {
        /// Validate the initial snapshot and start at the curve-selection prompt.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                frame: input.family.cplane,
                options: input.family.options,
                selected_operand: None,
                selected_name: None,
                extracted_circle: None,
                stage: StageV1::SelectCurve,
                pending: None,
                next_service_id: 1,
                history_intent: HistoryIntentV1::NoNewRecord,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::SelectCurve,
                    diagnostic: None,
                    actions: default_actions(),
                },
            };
            Ok((session, step))
        }

        /// The prompt the session is currently waiting on, if any.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::SelectCurve => Some(FamilyPromptV1::SelectCurve),
                StageV1::DimLocation => Some(FamilyPromptV1::DimLocation),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        /// True once the session has finished or cancelled.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// The outstanding service request, if the session is waiting on one.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// The last accepted event correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Persisted command options (`AnnotationStyle`, `PointOnCurve`) held in
        /// session state. Remains inspectable after completion or cancellation.
        pub fn options(&self) -> &DimRadiusOptionsV1 {
            &self.options
        }

        /// The recorded Undo intent of this session (`NoNewRecord` unless a
        /// dimension commit plan was produced).
        pub fn history_intent(&self) -> HistoryIntentV1 {
            self.history_intent
        }

        /// Progress the session by one event. On `Err`, the session is unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "DimRadius: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "DimRadius: unsupported event schema version",
                ));
            }
            validate_event_bounds(&event)?;
            self.admit(&event.correlation)?;
            let correlation = event.correlation;
            let mut next = self.clone();
            next.correlation = correlation;
            next.revision = correlation.document_revision;
            let outcome = match event.value {
                EventValueV1::Parsed(input) => next.feed_parsed(input)?,
                EventValueV1::ServiceReply(reply) => next.feed_reply(reply, &correlation)?,
            };
            match &outcome {
                StepOutcomeV1::Ready { .. } => {
                    next.stage = StageV1::Closed;
                    next.pending = None;
                    next.history_intent = HistoryIntentV1::ExistingSingleRecordOnApply;
                }
                StepOutcomeV1::Cancelled
                | StepOutcomeV1::NoChange { .. }
                | StepOutcomeV1::Refused { terminal: true, .. } => {
                    next.stage = StageV1::Closed;
                    next.pending = None;
                    next.history_intent = HistoryIntentV1::NoNewRecord;
                }
                StepOutcomeV1::AwaitInput { .. }
                | StepOutcomeV1::AwaitService { .. }
                | StepOutcomeV1::Refused {
                    terminal: false, ..
                } => {}
            }
            *self = next;
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome,
            })
        }

        fn error(
            &self,
            code: ErrorCodeV1,
            correlation: Option<CorrelationV1>,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> ErrorV1 {
            ErrorV1::new(code, correlation, field, diagnostic, false)
        }

        fn retry(
            &self,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepOutcomeV1 {
            let prompt = match self.stage {
                StageV1::SelectCurve => FamilyPromptV1::SelectCurve,
                StageV1::DimLocation => FamilyPromptV1::DimLocation,
                StageV1::Service | StageV1::Closed => FamilyPromptV1::SelectCurve,
            };
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
                actions: default_actions(),
            }
        }

        fn admit(&self, correlation: &CorrelationV1) -> Result<(), ErrorV1> {
            if correlation.session_id != self.session_id
                || correlation.document_id != self.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "DimRadius: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "DimRadius: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DimRadius: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DimRadius: the request was already accepted",
                ));
            }
            if self
                .correlation
                .request_id
                .checked_add(1)
                .is_none_or(|next| next != correlation.request_id)
            {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DimRadius: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::Service {
                return match input {
                    ParsedInputV1::Cancel | ParsedInputV1::Enter => Ok(StepOutcomeV1::Cancelled),
                    _ => Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(self.correlation),
                        FamilyFieldV1::ServiceReply,
                        "DimRadius: a service reply is required",
                    )),
                };
            }
            match input {
                ParsedInputV1::Enter | ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Option(option) => Ok(self.apply_option(option)),
                ParsedInputV1::Text(text) => Ok(self.handle_text(&text)),
                ParsedInputV1::Select(operands) => self.handle_select(operands),
                ParsedInputV1::SelectCurve(selection) => Ok(self.handle_select_curve(selection)),
                ParsedInputV1::Point(point) | ParsedInputV1::DimLocation(point) => {
                    self.handle_point(point)
                }
                ParsedInputV1::Scalar(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Scalar,
                    "DimRadius: a scalar does not answer this prompt",
                )),
            }
        }

        fn apply_option(&mut self, option: DimRadiusOptionV1) -> StepOutcomeV1 {
            let prompt = self.prompt().unwrap_or(FamilyPromptV1::SelectCurve);
            match option {
                DimRadiusOptionV1::AnnotationStyle(style) => {
                    if let Err(err) = style.validate() {
                        return self.retry(
                            ErrorCodeV1::InvalidStyle,
                            FamilyFieldV1::AnnotationStyle,
                            &err.to_string(),
                        );
                    }
                    self.options.annotation_style = style;
                }
                DimRadiusOptionV1::PointOnCurve(pt) => {
                    if let (Some(circle), Some(name)) =
                        (&self.extracted_circle, &self.selected_name)
                    {
                        if let Err(err) = resolve_point_on_curve(circle, name, pt) {
                            return self.retry(
                                ErrorCodeV1::PointOnCurveDegenerate,
                                FamilyFieldV1::PointOnCurve,
                                &err.to_string(),
                            );
                        }
                    }
                    self.options.point_on_curve = Some(pt);
                }
                DimRadiusOptionV1::ClearPointOnCurve => {
                    self.options.point_on_curve = None;
                }
            }
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: None,
                actions: default_actions(),
            }
        }

        fn handle_text(&self, text: &str) -> StepOutcomeV1 {
            let word = text.trim();
            if word.eq_ignore_ascii_case("AnnotationStyle") {
                return self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::AnnotationStyle,
                    "DimRadius: supply AnnotationStyle through Option(AnnotationStyle(...))",
                );
            }
            if word.eq_ignore_ascii_case("PointOnCurve") {
                return self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::PointOnCurve,
                    "DimRadius: pick a point for PointOnCurve",
                );
            }
            self.retry(
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Text,
                "DimRadius: text input is not supported at this prompt",
            )
        }

        fn handle_select(&mut self, operands: Vec<OperandRefV1>) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::SelectCurve {
                return Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "DimRadius: curve selection is complete; specify dimension location",
                ));
            }
            if operands.len() != 1 {
                return Ok(self.retry(
                    ErrorCodeV1::InvalidSelection,
                    FamilyFieldV1::Selection,
                    "DimRadius: select a single circle, arc, or circular edge",
                ));
            }
            let operand = operands[0].clone();
            if let Err(err) = validate_radius_operand(&operand, Some(self.correlation)) {
                return Ok(self.retry(err.code, FamilyFieldV1::Selection, &err.diagnostic));
            }
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "DimRadius: the service request counter is exhausted",
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::ResolveCircularSource,
                },
                request: FamilyServiceRequestV1::ResolveCircularSource {
                    operand,
                    cplane: self.frame,
                },
            };
            self.stage = StageV1::Service;
            self.pending = Some(request.clone());
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn handle_select_curve(&mut self, selection: ExactCurveSelectionV1) -> StepOutcomeV1 {
            if self.stage != StageV1::SelectCurve {
                return self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::CurveSelection,
                    "DimRadius: curve is already selected; specify dimension location",
                );
            }
            if selection.object_name.is_empty() {
                return self.retry(
                    ErrorCodeV1::InvalidCurveData,
                    FamilyFieldV1::CurveSelection,
                    "DimRadius: selected curve must carry an object name",
                );
            }
            if let Err(err) = validate_radius_operand(&selection.operand, Some(self.correlation)) {
                return self.retry(err.code, FamilyFieldV1::CurveSelection, &err.diagnostic);
            }
            let circle = match extract_circle(&selection.object_name, &selection.source) {
                Ok(c) => c,
                Err(err) => {
                    let code = match &err {
                        DimRadiusError::NonCircularCurve { .. } => ErrorCodeV1::NonCircularCurve,
                        DimRadiusError::InvalidRadius { .. } => ErrorCodeV1::InvalidRadius,
                        _ => ErrorCodeV1::InvalidCurveData,
                    };
                    let msg = bound_named_error_diagnostic(&err);
                    return self.retry(code, FamilyFieldV1::CurveSelection, &msg);
                }
            };
            if let Some(poc) = self.options.point_on_curve {
                if let Err(err) = resolve_point_on_curve(&circle, &selection.object_name, poc) {
                    let msg = bound_named_error_diagnostic(&err);
                    return self.retry(
                        ErrorCodeV1::PointOnCurveDegenerate,
                        FamilyFieldV1::PointOnCurve,
                        &msg,
                    );
                }
            }
            self.selected_operand = Some(selection.operand);
            self.selected_name = Some(selection.object_name);
            self.extracted_circle = Some(circle);
            self.stage = StageV1::DimLocation;
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::DimLocation,
                diagnostic: None,
                actions: default_actions(),
            }
        }

        fn handle_point(&mut self, point: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::SelectCurve => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::CurveSelection,
                    "DimRadius: select a circle, arc, or circular edge first",
                )),
                StageV1::DimLocation => {
                    let (Some(operand), Some(name), Some(circle)) = (
                        self.selected_operand.clone(),
                        self.selected_name.as_deref(),
                        self.extracted_circle,
                    ) else {
                        return Err(self.error(
                            ErrorCodeV1::OutOfOrderRequest,
                            Some(self.correlation),
                            FamilyFieldV1::Family,
                            "DimRadius: curve selection state is incomplete",
                        ));
                    };
                    let record = match build_dim_radius(
                        &circle,
                        name,
                        self.options.point_on_curve,
                        point,
                        &self.options.annotation_style,
                    ) {
                        Ok(rec) => rec,
                        Err(err) => {
                            let code = match err {
                                DimRadiusError::PointOnCurveDegenerate { .. } => {
                                    ErrorCodeV1::PointOnCurveDegenerate
                                }
                                DimRadiusError::InvalidStyle { .. }
                                | DimRadiusError::FormatError(_) => ErrorCodeV1::InvalidStyle,
                                _ => ErrorCodeV1::InvalidCurveData,
                            };
                            return Ok(self.retry(
                                code,
                                FamilyFieldV1::DimLocation,
                                &err.to_string(),
                            ));
                        }
                    };
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation: self.correlation,
                        expected_operands: vec![operand],
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::DimRadius {
                            object_name: record.object_name,
                            center: record.center,
                            normal: record.normal,
                            arrow_point: record.arrow_point,
                            text_location: record.text_location,
                            leader_points: record.leader_points,
                            radius: record.radius,
                            formatted_text: record.formatted_text,
                            annotation_style: record.style,
                            is_full_circle: record.is_full_circle,
                            producer: DimRadiusProducerV1::ExactRadialDimension,
                        },
                    };
                    plan.validate()?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
                StageV1::Service | StageV1::Closed => unreachable!("handled in feed_parsed"),
            }
        }

        fn feed_reply(
            &mut self,
            reply: ServiceReplyV1,
            event: &CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(request) = self.pending.clone() else {
                return Err(self.error(
                    ErrorCodeV1::UnexpectedService,
                    Some(*event),
                    FamilyFieldV1::ServiceReply,
                    "DimRadius: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "DimRadius: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "DimRadius: the service reply belongs to another session or document",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "DimRadius: the service reply does not answer this request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "DimRadius: the service reply has the wrong kind",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "DimRadius: the service reply is stale",
                ));
            }
            if event.document_revision > request.correlation.base_revision {
                self.pending = None;
                self.stage = StageV1::SelectCurve;
                return Ok(self.retry(
                    ErrorCodeV1::StaleRevision,
                    FamilyFieldV1::DocumentRevision,
                    "DimRadius: document changed during curve resolution; reselect curve",
                ));
            }
            if let FamilyServiceResultV1::CurveResolved { selection } = &reply.result {
                let FamilyServiceRequestV1::ResolveCircularSource { operand, .. } =
                    &request.request;
                if &selection.operand != operand {
                    return Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(*event),
                        FamilyFieldV1::ServiceReply,
                        "DimRadius: resolved curve operand does not match pending request",
                    ));
                }
                validate_radius_operand(&selection.operand, Some(*event))?;
            }
            self.pending = None;
            self.stage = StageV1::SelectCurve;
            match reply.result {
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    refusal.error.validate()?;
                    if let Some(err_corr) = refusal.error.correlation {
                        if err_corr.session_id != self.session_id
                            || err_corr.document_id != self.document_id
                        {
                            return Err(self.error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "DimRadius: the service refusal belongs to another session or document",
                            ));
                        }
                    }
                    if refusal.error.retryable {
                        Ok(StepOutcomeV1::AwaitInput {
                            prompt: FamilyPromptV1::SelectCurve,
                            diagnostic: Some(refusal.error),
                            actions: default_actions(),
                        })
                    } else {
                        Ok(StepOutcomeV1::Refused {
                            error: refusal.error,
                            terminal: true,
                        })
                    }
                }
                FamilyServiceResultV1::CurveResolved { selection } => {
                    Ok(self.handle_select_curve(selection))
                }
            }
        }
    }

    fn validate_input(input: &InputV1) -> Result<(), ErrorV1> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "DimRadius: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "DimRadius: begin uses request 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "DimRadius: the operand list exceeds the record limit",
        )?;
        for operand in &input.operands {
            validate_operand(operand)?;
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "DimRadius: the input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "DimRadius: the input frame disagrees with the family cplane",
                    false,
                ));
            }
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "DimRadius: the construction plane is not finite",
                false,
            ));
        }
        if let Err(err) = input.family.options.annotation_style.validate() {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidStyle,
                Some(input.correlation),
                FamilyFieldV1::AnnotationStyle,
                &err.to_string(),
                false,
            ));
        }
        if let Some(poc) = input.family.options.point_on_curve {
            validate_finite_point(
                poc,
                input.correlation,
                FamilyFieldV1::PointOnCurve,
                "DimRadius: PointOnCurve is not finite",
            )?;
        }
        match input.family.operation {
            DimRadiusOperationV1::DimRadius => {}
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let correlation = event.correlation;
        match &event.value {
            EventValueV1::Parsed(input) => match input {
                ParsedInputV1::Text(text) => {
                    if text.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Text,
                            "DimRadius: the text exceeds the text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(
                        operands,
                        correlation,
                        FamilyFieldV1::Operand,
                        "DimRadius: the selection exceeds the record limit",
                    )?;
                    for operand in operands {
                        validate_operand(operand)?;
                    }
                }
                ParsedInputV1::SelectCurve(selection) => {
                    if selection.object_name.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::CurveSelection,
                            "DimRadius: object name exceeds text limit",
                            false,
                        ));
                    }
                    validate_operand(&selection.operand)?;
                    validate_source_bounds(&selection.source, correlation)?;
                }
                ParsedInputV1::Point(point) | ParsedInputV1::DimLocation(point) => {
                    validate_finite_point(
                        *point,
                        correlation,
                        FamilyFieldV1::Point,
                        "DimRadius: the point is not finite",
                    )?;
                }
                ParsedInputV1::Scalar(value) => {
                    validate_finite_scalar(
                        *value,
                        correlation,
                        FamilyFieldV1::Scalar,
                        "DimRadius: the scalar is not finite",
                    )?;
                }
                ParsedInputV1::Option(DimRadiusOptionV1::PointOnCurve(point)) => {
                    validate_finite_point(
                        *point,
                        correlation,
                        FamilyFieldV1::PointOnCurve,
                        "DimRadius: PointOnCurve is not finite",
                    )?;
                }
                ParsedInputV1::Option(DimRadiusOptionV1::AnnotationStyle(_))
                | ParsedInputV1::Option(DimRadiusOptionV1::ClearPointOnCurve)
                | ParsedInputV1::Enter
                | ParsedInputV1::Cancel => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "DimRadius: unsupported service reply schema version",
                        false,
                    ));
                }
                if let FamilyServiceResultV1::CurveResolved { selection } = &reply.result {
                    if selection.object_name.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::ServiceReply,
                            "DimRadius: resolved object name exceeds text limit",
                            false,
                        ));
                    }
                    validate_operand(&selection.operand)?;
                    validate_source_bounds(&selection.source, correlation)?;
                }
            }
        }
        Ok(())
    }
}
