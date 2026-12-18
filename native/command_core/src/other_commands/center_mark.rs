//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `CenterMark` command-state and annotation planning (Issue #952).
//!
//! Places center marks (cross segments, optionally with center-line extension
//! rays) at the exact center of circles, circular arcs, or circular edges of
//! analytic cylinder masters.
//!
//! This module is a Rust-only V1 library contract following the
//! `other_commands` offline session pattern (`Session::begin` / `Session::feed`).
//! It never touches Python, a host pointer, or a live document, and does not
//! allocate a production `CommandId`, `catalog.rs` `NATIVE` entry, or C ABI
//! export. Exact center, radius, plane basis, and segment geometry are computed
//! by `narwhal_pure_core::center_mark` (and display text formatting via
//! `narwhal_pure_core::unitformat`), never from a bounding box or display mesh.
//!
//! # State machine
//!
//! ```text
//! begin(request 1) -> SelectCircularCurves (or ConfirmSelection if preselected)
//!   |-- SelectCircular(valid curves/edges) -> ConfirmSelection (accumulates multiple)
//!   |-- SelectCircular(non-circular)       -> same prompt with retryable diagnostic
//!   |-- Option(Style...) / Text("Style=")  -> same prompt, persists style in session
//!   |-- Enter (with >= 1 targets)          -> Ready { PlanV1 (ExistingSingleRecordOnApply) }
//!   |-- Enter (with 0 targets) / Cancel    -> Cancelled (HistoryIntentV1::NoNewRecord)
//! ```
//!
//! # OURS choices
//!
//! - The V1 record envelope, correlation/request watermark rules, resource
//!   bounds, and atomic batch selection validation are this project's contract.
//! - `Style` is a command-level option that persists across prompts in the
//!   session and drives all emitted center-mark annotation records on commit.

pub mod v1 {
    use narwhal_pure_core::center_mark::{
        build_center_mark, extract_exact_circle, format_annotation_length, AnnotationStyle,
        AnnotationStyleTable, CenterMarkError, CircularInput, ExactCircle, MAX_ANNOTATION_STYLES,
    };
    use std::collections::HashSet;

    /// Only schema version accepted or emitted by this module.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output annotation instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum UTF-8 bytes in one text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate payload bytes across tokens/records/text in one envelope.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    /// World point or vector in model units.
    pub type Point3 = [f64; 3];

    /// Stable 16-byte object identity; all-zero is invalid.
    pub type ObjectIdV1 = [u8; 16];

    /// Sub-object kind of an owner component reference.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Typed sub-object reference.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Object (or sub-object edge) reference at an exact revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Captured construction-plane facts.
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

        /// True when all coordinates are finite.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }
    }

    /// Session-local correlation header.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Typed error codes for the `CenterMark` family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ErrorCodeV1 {
        UnsupportedVersion,
        InvalidIdentity,
        StaleRevision,
        DuplicateRequest,
        OutOfOrderRequest,
        NonFinite,
        LimitExceeded,
        UnsupportedRoute,
        AlreadyComplete,
        NonCircularCurve,
        DegenerateGeometry,
        InvalidBasis,
        InvalidNurbs,
        UnknownAnnotationStyle,
        InvalidAnnotationStyle,
    }

    /// Typed field tag for diagnostics.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        RequestId,
        DocumentRevision,
        CPlane,
        Operand,
        Selection,
        Style,
        StyleTable,
        Text,
        Option,
        Plan,
        ConsumeIds,
        Family,
    }

    /// Bounded diagnostic error.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ErrorV1 {
        pub schema_version: u32,
        pub code: ErrorCodeV1,
        pub correlation: Option<CorrelationV1>,
        pub field: FamilyFieldV1,
        pub diagnostic: String,
        pub retryable: bool,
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
                correlation,
                field,
                diagnostic: diagnostic.to_owned(),
                retryable,
            }
        }

        /// Structural validation of an error record.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "CenterMark: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "CenterMark: error diagnostic exceeds the text limit",
                    false,
                ));
            }
            if let Some(corr) = self.correlation {
                validate_identity(&corr)?;
            }
            Ok(())
        }
    }

    /// Annotation style parameters stored in session state and emitted records.
    #[derive(Clone, Debug, PartialEq)]
    pub struct AnnotationStyleV1 {
        pub name: String,
        pub mark_size: f64,
        pub show_center_lines: bool,
        pub center_line_extension: f64,
        pub gap: f64,
    }

    impl Default for AnnotationStyleV1 {
        fn default() -> Self {
            Self::from_pure(&AnnotationStyle::default())
        }
    }

    impl AnnotationStyleV1 {
        pub fn new(
            name: impl Into<String>,
            mark_size: f64,
            show_center_lines: bool,
            center_line_extension: f64,
            gap: f64,
        ) -> Self {
            Self {
                name: name.into(),
                mark_size,
                show_center_lines,
                center_line_extension,
                gap,
            }
        }

        fn to_pure(&self) -> AnnotationStyle {
            AnnotationStyle {
                name: self.name.clone(),
                mark_size: self.mark_size,
                show_center_lines: self.show_center_lines,
                center_line_extension: self.center_line_extension,
                gap: self.gap,
            }
        }

        fn from_pure(pure: &AnnotationStyle) -> Self {
            Self {
                name: pure.name.clone(),
                mark_size: pure.mark_size,
                show_center_lines: pure.show_center_lines,
                center_line_extension: pure.center_line_extension,
                gap: pure.gap,
            }
        }

        /// Validate finite bounds and positive `mark_size` / non-negative `gap` & extension.
        pub fn validate(&self, correlation: Option<CorrelationV1>) -> Result<(), ErrorV1> {
            if self.name.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Style,
                    "CenterMark: annotation style name exceeds text limit",
                    false,
                ));
            }
            if !self.mark_size.is_finite()
                || !self.center_line_extension.is_finite()
                || !self.gap.is_finite()
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    correlation,
                    FamilyFieldV1::Style,
                    "CenterMark: annotation style parameter is not finite",
                    false,
                ));
            }
            self.to_pure().validate().map_err(|err| {
                let code = match err {
                    CenterMarkError::NonFinite => ErrorCodeV1::NonFinite,
                    _ => ErrorCodeV1::InvalidAnnotationStyle,
                };
                ErrorV1::new(
                    code,
                    correlation,
                    FamilyFieldV1::Style,
                    "CenterMark: annotation style parameters are invalid",
                    false,
                )
            })
        }
    }

    /// Table of named annotation styles available in the session.
    #[derive(Clone, Debug, PartialEq)]
    pub struct AnnotationStyleTableV1 {
        pub styles: Vec<AnnotationStyleV1>,
    }

    impl Default for AnnotationStyleTableV1 {
        fn default() -> Self {
            Self {
                styles: vec![AnnotationStyleV1::default()],
            }
        }
    }

    impl AnnotationStyleTableV1 {
        fn to_pure_table(
            &self,
            correlation: Option<CorrelationV1>,
        ) -> Result<AnnotationStyleTable, ErrorV1> {
            if self.styles.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidAnnotationStyle,
                    correlation,
                    FamilyFieldV1::StyleTable,
                    "CenterMark: annotation style table must contain at least one style",
                    false,
                ));
            }
            if self.styles.len() > MAX_ANNOTATION_STYLES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::StyleTable,
                    "CenterMark: annotation style table exceeds the maximum style limit",
                    false,
                ));
            }
            let mut pure_styles = Vec::with_capacity(self.styles.len());
            for style in &self.styles {
                style.validate(correlation)?;
                pure_styles.push(style.to_pure());
            }
            AnnotationStyleTable::from_styles(pure_styles).map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::InvalidAnnotationStyle,
                    correlation,
                    FamilyFieldV1::StyleTable,
                    "CenterMark: annotation style table is invalid",
                    false,
                )
            })
        }
    }

    /// Exact curve/edge representation supplied by the caller or exact service.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ExactCircularGeometryV1 {
        AnalyticCircle {
            center: Point3,
            x_axis: Point3,
            y_axis: Point3,
            normal: Point3,
            radius: f64,
        },
        NurbsCurve {
            order: usize,
            knots: Vec<f64>,
            cvs: Vec<f64>,
            rational: bool,
        },
        NurbsEuclidean {
            degree: usize,
            poles: Vec<f64>,
            weights: Option<Vec<f64>>,
            knots: Vec<f64>,
        },
        OpenNurbsRecord(Vec<u8>),
        CylinderEdgeMaster {
            axis_point: Point3,
            axis_dir: Point3,
            radius: f64,
            ref_x_axis: Option<Point3>,
        },
    }

    impl ExactCircularGeometryV1 {
        fn payload_bytes(&self) -> Option<usize> {
            match self {
                Self::AnalyticCircle { .. } | Self::CylinderEdgeMaster { .. } => Some(0),
                Self::NurbsCurve { knots, cvs, .. } => {
                    knots.len().checked_add(cvs.len())?.checked_mul(8)
                }
                Self::NurbsEuclidean {
                    poles,
                    weights,
                    knots,
                    ..
                } => {
                    let w_len = weights.as_ref().map_or(0, Vec::len);
                    poles
                        .len()
                        .checked_add(w_len)?
                        .checked_add(knots.len())?
                        .checked_mul(8)
                }
                Self::OpenNurbsRecord(bytes) => Some(bytes.len()),
            }
        }

        fn check_finite(&self, correlation: Option<CorrelationV1>) -> Result<(), ErrorV1> {
            let finite = match self {
                Self::AnalyticCircle {
                    center,
                    x_axis,
                    y_axis,
                    normal,
                    radius,
                } => {
                    center
                        .iter()
                        .chain(x_axis)
                        .chain(y_axis)
                        .chain(normal)
                        .all(|v| v.is_finite())
                        && radius.is_finite()
                }
                Self::NurbsCurve { knots, cvs, .. } => {
                    knots.iter().all(|v| v.is_finite()) && cvs.iter().all(|v| v.is_finite())
                }
                Self::NurbsEuclidean {
                    poles,
                    weights,
                    knots,
                    ..
                } => {
                    poles.iter().all(|v| v.is_finite())
                        && weights
                            .as_ref()
                            .is_none_or(|ws| ws.iter().all(|v| v.is_finite()))
                        && knots.iter().all(|v| v.is_finite())
                }
                Self::OpenNurbsRecord(_) => true,
                Self::CylinderEdgeMaster {
                    axis_point,
                    axis_dir,
                    radius,
                    ref_x_axis,
                } => {
                    axis_point.iter().chain(axis_dir).all(|v| v.is_finite())
                        && radius.is_finite()
                        && ref_x_axis
                            .as_ref()
                            .is_none_or(|rx| rx.iter().all(|v| v.is_finite()))
                }
            };
            if !finite {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    correlation,
                    FamilyFieldV1::Selection,
                    "CenterMark: circular geometry contains a non-finite number",
                    false,
                ));
            }
            Ok(())
        }

        fn as_pure_input(&self) -> CircularInput<'_> {
            match self {
                Self::AnalyticCircle {
                    center,
                    x_axis,
                    y_axis,
                    normal,
                    radius,
                } => CircularInput::AnalyticCircle {
                    center: *center,
                    x_axis: *x_axis,
                    y_axis: *y_axis,
                    normal: *normal,
                    radius: *radius,
                },
                Self::NurbsCurve {
                    order,
                    knots,
                    cvs,
                    rational,
                } => CircularInput::NurbsCurve {
                    order: *order,
                    knots,
                    cvs,
                    rational: *rational,
                },
                Self::NurbsEuclidean {
                    degree,
                    poles,
                    weights,
                    knots,
                } => CircularInput::NurbsEuclidean {
                    degree: *degree,
                    poles,
                    weights: weights.as_deref(),
                    knots,
                },
                Self::OpenNurbsRecord(bytes) => CircularInput::OpenNurbsRecord(bytes),
                Self::CylinderEdgeMaster {
                    axis_point,
                    axis_dir,
                    radius,
                    ref_x_axis,
                } => CircularInput::CylinderEdgeMaster {
                    axis_point: *axis_point,
                    axis_dir: *axis_dir,
                    radius: *radius,
                    ref_x_axis: *ref_x_axis,
                },
            }
        }
    }

    /// One candidate circular curve or cylinder master edge selection.
    #[derive(Clone, Debug, PartialEq)]
    pub struct CircularTargetInputV1 {
        pub operand: OperandRefV1,
        pub geometry: ExactCircularGeometryV1,
    }

    /// Operation implemented by this module.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum CenterMarkOperationV1 {
        CenterMark,
    }

    /// Family initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: CenterMarkOperationV1,
        pub cplane: CPlaneFrameV1,
        pub style_table: AnnotationStyleTableV1,
        pub initial_style: Option<String>,
        pub preselected: Vec<CircularTargetInputV1>,
    }

    /// Complete initial snapshot for `Session::begin`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Command options accepted at any live prompt.
    #[derive(Clone, Debug, PartialEq)]
    pub enum CenterMarkOptionV1 {
        StyleByName(String),
        StyleSpec(AnnotationStyleV1),
    }

    /// Parsed input events accepted by `Session::feed`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        SelectCircular(Vec<CircularTargetInputV1>),
        ConfirmSelection,
        Option(CenterMarkOptionV1),
        Text(String),
        Point(Point3),
        Scalar(f64),
        Select(Vec<OperandRefV1>),
    }

    /// Bounded session event.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: ParsedInputV1,
    }

    /// Declared session actions available at an `AwaitInput` prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        SelectCircular,
        Style,
        ConfirmSelection,
        Cancel,
    }

    /// Active prompt of the session.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectCircularCurves,
        ConfirmSelection,
    }

    impl FamilyPromptV1 {
        /// Human-readable command-line prompt label.
        pub fn text(self) -> &'static str {
            match self {
                Self::SelectCircularCurves => "Select circular curves or edges:",
                Self::ConfirmSelection => {
                    "Select more circular curves or edges, or press Enter to place center marks:"
                }
            }
        }
    }

    /// Reason an accepted event produced no change.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        EmptySelectionConfirmed,
    }

    /// Undo intent of the session/plan.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Emitted center-mark annotation object record for one selected circle/arc/edge.
    #[derive(Clone, Debug, PartialEq)]
    pub struct CenterMarkAnnotationRecordV1 {
        pub source_operand: OperandRefV1,
        pub style_name: String,
        pub center: Point3,
        pub radius: f64,
        pub formatted_radius: String,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub normal: Point3,
        pub cross_segments: [[Point3; 2]; 2],
        pub extension_segments: Vec<[Point3; 2]>,
    }

    /// Operation-specific plan payload emitted on commit.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        CenterMarks {
            style: AnnotationStyleV1,
            records: Vec<CenterMarkAnnotationRecordV1>,
        },
    }

    /// Immutable commit intent carrying emitted annotation records.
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
        /// Validate schema version, correlation, bounds, and family invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "CenterMark: unsupported plan schema version",
                    false,
                ));
            }
            let corr = Some(self.correlation);
            validate_identity(&self.correlation)?;
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "CenterMark: source circular objects are never consumed",
                    false,
                ));
            }
            let op_count = operand_records(&self.expected_operands).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "CenterMark: expected operand count overflows",
                    false,
                )
            })?;
            if op_count > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "CenterMark: expected operands exceed the record limit",
                    false,
                ));
            }
            for op in &self.expected_operands {
                validate_operand(op, corr)?;
            }
            match &self.family {
                FamilyPlanV1::CenterMarks { style, records } => {
                    if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Plan,
                            "CenterMark: committed plan must use ExistingSingleRecordOnApply",
                            false,
                        ));
                    }
                    style.validate(corr)?;
                    if records.is_empty() || records.len() > MAX_OUTPUT_INSTANCES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Plan,
                            "CenterMark: output record count is out of bounds",
                            false,
                        ));
                    }
                    if records.len() != self.expected_operands.len() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Plan,
                            "CenterMark: emitted record count mismatches expected operands",
                            false,
                        ));
                    }
                    let mut aggregate_payload = 0usize;
                    let mut total_plan_records = op_count;
                    for (rec, expected_op) in records.iter().zip(&self.expected_operands) {
                        if rec.extension_segments.len() > 4 {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::Plan,
                                "CenterMark: extension segment count exceeds 4",
                                false,
                            ));
                        }
                        // Each record contributes 1 record + 2 cross + extension_segments + optional component.
                        total_plan_records = total_plan_records
                            .checked_add(3 + rec.extension_segments.len())
                            .and_then(|n| {
                                n.checked_add(usize::from(rec.source_operand.component.is_some()))
                            })
                            .ok_or_else(|| {
                                ErrorV1::new(
                                    ErrorCodeV1::LimitExceeded,
                                    corr,
                                    FamilyFieldV1::Plan,
                                    "CenterMark: plan record count overflows",
                                    false,
                                )
                            })?;
                        if total_plan_records > MAX_RECORDS {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::Plan,
                                "CenterMark: plan exceeds the record limit",
                                false,
                            ));
                        }
                        validate_operand(&rec.source_operand, corr)?;
                        if rec.source_operand != *expected_op {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Plan,
                                "CenterMark: emitted record operand order mismatch",
                                false,
                            ));
                        }
                        if rec.style_name != style.name {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Plan,
                                "CenterMark: record style_name disagrees with plan style",
                                false,
                            ));
                        }
                        if rec.style_name.len() > MAX_TEXT_BYTES
                            || rec.formatted_radius.len() > MAX_TEXT_BYTES
                        {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::Plan,
                                "CenterMark: record text exceeds the text limit",
                                false,
                            ));
                        }
                        aggregate_payload = aggregate_payload
                            .checked_add(rec.style_name.len())
                            .and_then(|n| n.checked_add(rec.formatted_radius.len()))
                            .ok_or_else(|| {
                                ErrorV1::new(
                                    ErrorCodeV1::LimitExceeded,
                                    corr,
                                    FamilyFieldV1::Plan,
                                    "CenterMark: aggregate plan text payload overflows",
                                    false,
                                )
                            })?;
                        if aggregate_payload > MAX_PAYLOAD_BYTES {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::Plan,
                                "CenterMark: aggregate plan text payload exceeds limit",
                                false,
                            ));
                        }
                        let vals_finite = rec
                            .center
                            .iter()
                            .chain(&rec.x_axis)
                            .chain(&rec.y_axis)
                            .chain(&rec.normal)
                            .chain([&rec.radius])
                            .all(|v| v.is_finite())
                            && rec
                                .cross_segments
                                .iter()
                                .flatten()
                                .flatten()
                                .all(|v| v.is_finite())
                            && rec
                                .extension_segments
                                .iter()
                                .flatten()
                                .flatten()
                                .all(|v| v.is_finite());
                        if !vals_finite || rec.radius <= 0.0 {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                corr,
                                FamilyFieldV1::Plan,
                                "CenterMark: emitted record contains invalid geometry",
                                false,
                            ));
                        }
                    }
                }
            }
            Ok(())
        }
    }

    /// Typed outcome of one step.
    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)]
    pub enum StepOutcomeV1 {
        AwaitInput {
            prompt: FamilyPromptV1,
            diagnostic: Option<ErrorV1>,
            actions: Vec<ActionV1>,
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

    /// Versioned step reply.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    impl StepV1 {
        /// Validate step version, correlation, and nested outcome correlations.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(self.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "CenterMark: unsupported step schema version",
                    false,
                ));
            }
            validate_identity(&self.correlation)?;
            match &self.outcome {
                StepOutcomeV1::AwaitInput {
                    diagnostic,
                    actions,
                    ..
                } => {
                    if actions.len() > MAX_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(self.correlation),
                            FamilyFieldV1::Family,
                            "CenterMark: action list exceeds limit",
                            false,
                        ));
                    }
                    if let Some(err) = diagnostic {
                        err.validate()?;
                        if let Some(err_corr) = err.correlation {
                            if err_corr != self.correlation {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::InvalidIdentity,
                                    Some(self.correlation),
                                    FamilyFieldV1::Family,
                                    "CenterMark: diagnostic correlation disagrees with step correlation",
                                    false,
                                ));
                            }
                        }
                    }
                }
                StepOutcomeV1::Ready { plan } => {
                    plan.validate()?;
                    if plan.correlation != self.correlation {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            Some(self.correlation),
                            FamilyFieldV1::Plan,
                            "CenterMark: plan correlation disagrees with step correlation",
                            false,
                        ));
                    }
                }
                StepOutcomeV1::Refused { error, .. } => {
                    error.validate()?;
                    if let Some(err_corr) = error.correlation {
                        if err_corr != self.correlation {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                Some(self.correlation),
                                FamilyFieldV1::Family,
                                "CenterMark: refusal correlation disagrees with step correlation",
                                false,
                            ));
                        }
                    }
                }
                StepOutcomeV1::NoChange { .. } | StepOutcomeV1::Cancelled => {}
            }
            Ok(())
        }
    }

    #[derive(Clone, Debug)]
    struct ResolvedTarget {
        operand: OperandRefV1,
        circle: ExactCircle,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        SelectCircularCurves,
        ConfirmSelection,
        Closed,
    }

    /// Independent offline `CenterMark` session.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        cplane: CPlaneFrameV1,
        style_table: AnnotationStyleTable,
        active_style: AnnotationStyleV1,
        targets: Vec<ResolvedTarget>,
        stage: StageV1,
        history_intent: HistoryIntentV1,
    }

    impl Session {
        /// Validate initial snapshot and start the session.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            if input.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "CenterMark: unsupported input schema version",
                    false,
                ));
            }
            validate_identity(&input.correlation)?;
            if input.correlation.request_id != 1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(input.correlation),
                    FamilyFieldV1::RequestId,
                    "CenterMark: begin uses request 1",
                    false,
                ));
            }
            let corr = Some(input.correlation);
            validate_operand_budget(&input.operands, input.correlation)?;
            for op in &input.operands {
                validate_operand(op, corr)?;
            }
            if !input.family.cplane.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    corr,
                    FamilyFieldV1::CPlane,
                    "CenterMark: construction plane is not finite",
                    false,
                ));
            }
            if let Some(frame) = input.frame {
                if !frame.is_finite() {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::CPlane,
                        "CenterMark: input frame is not finite",
                        false,
                    ));
                }
                if frame != input.family.cplane {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::CPlane,
                        "CenterMark: input frame disagrees with family cplane",
                        false,
                    ));
                }
            }
            match input.family.operation {
                CenterMarkOperationV1::CenterMark => {}
            }

            let style_table = input.family.style_table.to_pure_table(corr)?;
            let active_pure = match &input.family.initial_style {
                Some(name) => {
                    if name.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Style,
                            "CenterMark: style name exceeds text limit",
                            false,
                        ));
                    }
                    style_table.get(name).cloned().ok_or_else(|| {
                        ErrorV1::new(
                            ErrorCodeV1::UnknownAnnotationStyle,
                            corr,
                            FamilyFieldV1::Style,
                            "CenterMark: unknown initial annotation style",
                            false,
                        )
                    })?
                }
                None => style_table.styles().first().cloned().unwrap_or_default(),
            };
            let active_style = AnnotationStyleV1::from_pure(&active_pure);

            let mut targets = Vec::new();
            if !input.family.preselected.is_empty() {
                preflight_circular_batch(&input.family.preselected, corr)?;
                let resolved = resolve_batch(&input.family.preselected, corr)?;
                stage_unique_targets(&mut targets, resolved, corr)?;
            }

            let stage = if targets.is_empty() {
                StageV1::SelectCircularCurves
            } else {
                StageV1::ConfirmSelection
            };
            let session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                correlation: input.correlation,
                revision: input.correlation.document_revision,
                cplane: input.family.cplane,
                style_table,
                active_style,
                targets,
                stage,
                history_intent: HistoryIntentV1::NoNewRecord,
            };
            let prompt = session
                .prompt()
                .unwrap_or(FamilyPromptV1::SelectCircularCurves);
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation: input.correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt,
                    diagnostic: None,
                    actions: session.current_actions(),
                },
            };
            Ok((session, step))
        }

        /// Current prompt if the session is still live.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::SelectCircularCurves => Some(FamilyPromptV1::SelectCircularCurves),
                StageV1::ConfirmSelection => Some(FamilyPromptV1::ConfirmSelection),
                StageV1::Closed => None,
            }
        }

        /// True once the session has emitted `Ready`, `NoChange`, `Cancelled`,
        /// or a terminal refusal.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// Currently active annotation style persisted in the session.
        pub fn active_style(&self) -> &AnnotationStyleV1 {
            &self.active_style
        }

        /// Number of accepted circular curves/edges currently staged.
        pub fn selected_count(&self) -> usize {
            self.targets.len()
        }

        /// Undo history intent for this session. Remains `NoNewRecord` unless a
        /// `Ready` plan was emitted on commit.
        pub fn history_intent(&self) -> HistoryIntentV1 {
            self.history_intent
        }

        /// Last accepted event correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Active construction plane captured at session start.
        pub fn cplane(&self) -> CPlaneFrameV1 {
            self.cplane
        }

        /// Advance the session by one bounded event. On `Err`, the session is unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "CenterMark: the session is already complete",
                    false,
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    valid_corr_or_none(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "CenterMark: unsupported event schema version",
                    false,
                ));
            }
            validate_event_bounds(&event)?;
            self.admit(&event.correlation)?;
            if !self.targets.is_empty()
                && !matches!(event.value, ParsedInputV1::Cancel)
                && event.correlation.document_revision != self.revision
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    valid_corr_or_none(event.correlation),
                    FamilyFieldV1::DocumentRevision,
                    "CenterMark: document changed after curves or edges were selected",
                    false,
                ));
            }

            let correlation = event.correlation;
            let mut next = self.clone();
            next.correlation = correlation;
            next.revision = correlation.document_revision;

            let outcome = next.handle_parsed(event.value)?;
            match &outcome {
                StepOutcomeV1::Ready { .. } => {
                    next.stage = StageV1::Closed;
                    next.history_intent = HistoryIntentV1::ExistingSingleRecordOnApply;
                }
                StepOutcomeV1::NoChange { .. }
                | StepOutcomeV1::Cancelled
                | StepOutcomeV1::Refused { terminal: true, .. } => {
                    next.stage = StageV1::Closed;
                    next.history_intent = HistoryIntentV1::NoNewRecord;
                }
                StepOutcomeV1::AwaitInput { .. }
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

        fn current_actions(&self) -> Vec<ActionV1> {
            match self.stage {
                StageV1::SelectCircularCurves => {
                    vec![ActionV1::SelectCircular, ActionV1::Style, ActionV1::Cancel]
                }
                StageV1::ConfirmSelection => vec![
                    ActionV1::SelectCircular,
                    ActionV1::Style,
                    ActionV1::ConfirmSelection,
                    ActionV1::Cancel,
                ],
                StageV1::Closed => Vec::new(),
            }
        }

        fn retry(
            &self,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepOutcomeV1 {
            let prompt = self
                .prompt()
                .unwrap_or(FamilyPromptV1::SelectCircularCurves);
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
                actions: self.current_actions(),
            }
        }

        fn await_current(&self) -> StepOutcomeV1 {
            let prompt = self
                .prompt()
                .unwrap_or(FamilyPromptV1::SelectCircularCurves);
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: None,
                actions: self.current_actions(),
            }
        }

        fn admit(&self, correlation: &CorrelationV1) -> Result<(), ErrorV1> {
            let err_corr = valid_corr_or_none(*correlation);
            if correlation.session_id != self.session_id
                || correlation.document_id != self.document_id
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    err_corr,
                    FamilyFieldV1::Correlation,
                    "CenterMark: event belongs to another session or document",
                    false,
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    err_corr,
                    FamilyFieldV1::DocumentRevision,
                    "CenterMark: document revision is stale",
                    false,
                ));
            }
            if correlation.request_id == 0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    err_corr,
                    FamilyFieldV1::RequestId,
                    "CenterMark: request identity is nil",
                    false,
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::DuplicateRequest,
                    err_corr,
                    FamilyFieldV1::RequestId,
                    "CenterMark: duplicate request identity",
                    false,
                ));
            }
            if self
                .correlation
                .request_id
                .checked_add(1)
                .is_none_or(|expected| expected != correlation.request_id)
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    err_corr,
                    FamilyFieldV1::RequestId,
                    "CenterMark: requests must be consecutive",
                    false,
                ));
            }
            Ok(())
        }

        fn handle_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => {
                    if self.targets.is_empty() {
                        Ok(StepOutcomeV1::Cancelled)
                    } else {
                        self.commit()
                    }
                }
                ParsedInputV1::ConfirmSelection => {
                    if self.targets.is_empty() {
                        Ok(StepOutcomeV1::NoChange {
                            reason: FamilyNoChangeV1::EmptySelectionConfirmed,
                        })
                    } else {
                        self.commit()
                    }
                }
                ParsedInputV1::SelectCircular(items) => self.handle_select_circular(items),
                ParsedInputV1::Option(opt) => self.handle_option(opt),
                ParsedInputV1::Text(text) => self.handle_text(&text),
                ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "CenterMark: select a circular curve or edge",
                )),
                ParsedInputV1::Select(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "CenterMark: bare object IDs lack exact curve or edge geometry",
                )),
            }
        }

        fn handle_select_circular(
            &mut self,
            items: Vec<CircularTargetInputV1>,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if items.is_empty() {
                return Ok(self.retry(
                    ErrorCodeV1::NonCircularCurve,
                    FamilyFieldV1::Selection,
                    "CenterMark: selection is empty; select a circular curve or edge",
                ));
            }
            let corr = Some(self.correlation);
            let resolved = match resolve_batch(&items, corr) {
                Ok(batch) => batch,
                Err(err) if err.retryable => {
                    return Ok(StepOutcomeV1::AwaitInput {
                        prompt: self
                            .prompt()
                            .unwrap_or(FamilyPromptV1::SelectCircularCurves),
                        diagnostic: Some(err),
                        actions: self.current_actions(),
                    });
                }
                Err(err) => return Err(err),
            };

            let mut next_targets = self.targets.clone();
            stage_unique_targets(&mut next_targets, resolved, corr)?;
            self.targets = next_targets;
            self.stage = StageV1::ConfirmSelection;
            Ok(self.await_current())
        }

        fn handle_option(&mut self, option: CenterMarkOptionV1) -> Result<StepOutcomeV1, ErrorV1> {
            let corr = Some(self.correlation);
            match option {
                CenterMarkOptionV1::StyleByName(name) => {
                    let Some(found) = self.style_table.get(&name).cloned() else {
                        return Ok(self.retry(
                            ErrorCodeV1::UnknownAnnotationStyle,
                            FamilyFieldV1::Style,
                            "CenterMark: annotation style name was not found in style table",
                        ));
                    };
                    self.active_style = AnnotationStyleV1::from_pure(&found);
                    Ok(self.await_current())
                }
                CenterMarkOptionV1::StyleSpec(spec) => {
                    if let Err(err) = spec.validate(corr) {
                        if err.code == ErrorCodeV1::InvalidAnnotationStyle {
                            return Ok(self.retry(
                                ErrorCodeV1::InvalidAnnotationStyle,
                                FamilyFieldV1::Style,
                                &err.diagnostic,
                            ));
                        }
                        return Err(err);
                    }
                    let pure = spec.to_pure();
                    self.style_table.upsert(pure).map_err(|_| {
                        ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::StyleTable,
                            "CenterMark: annotation style table limit exceeded",
                            false,
                        )
                    })?;
                    self.active_style = spec;
                    Ok(self.await_current())
                }
            }
        }

        fn handle_text(&mut self, text: &str) -> Result<StepOutcomeV1, ErrorV1> {
            let trimmed = text.trim();
            if let Some((key, value)) = trimmed.split_once('=') {
                if key.trim().eq_ignore_ascii_case("Style") {
                    return self
                        .handle_option(CenterMarkOptionV1::StyleByName(value.trim().to_owned()));
                }
            }
            if trimmed.eq_ignore_ascii_case("Style") {
                return Ok(self.retry(
                    ErrorCodeV1::UnknownAnnotationStyle,
                    FamilyFieldV1::Option,
                    "CenterMark: supply an annotation style name (Style=<name>)",
                ));
            }
            Ok(self.retry(
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Text,
                "CenterMark: text input is not supported at this prompt",
            ))
        }

        fn commit(&self) -> Result<StepOutcomeV1, ErrorV1> {
            let corr = Some(self.correlation);
            let pure_style = self.active_style.to_pure();
            let mut expected_operands = Vec::with_capacity(self.targets.len());
            let mut records = Vec::with_capacity(self.targets.len());
            let mut aggregate_payload = 0usize;

            for target in &self.targets {
                let geom = build_center_mark(&target.circle, &pure_style).map_err(|err| {
                    map_pure_error(err, corr, false, "CenterMark: failed to build center mark")
                })?;
                let formatted_radius = format_annotation_length(geom.radius, "Decimal", 6)
                    .map_err(|_| {
                        ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::Plan,
                            "CenterMark: failed to format radius",
                            false,
                        )
                    })?;
                aggregate_payload = aggregate_payload
                    .checked_add(self.active_style.name.len())
                    .and_then(|n| n.checked_add(formatted_radius.len()))
                    .ok_or_else(|| {
                        ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Plan,
                            "CenterMark: aggregate plan text payload overflows",
                            false,
                        )
                    })?;
                if aggregate_payload > MAX_PAYLOAD_BYTES {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Plan,
                        "CenterMark: aggregate plan text payload exceeds limit",
                        false,
                    ));
                }
                expected_operands.push(target.operand);
                records.push(CenterMarkAnnotationRecordV1 {
                    source_operand: target.operand,
                    style_name: self.active_style.name.clone(),
                    center: geom.center,
                    radius: geom.radius,
                    formatted_radius,
                    x_axis: geom.basis.x_axis,
                    y_axis: geom.basis.y_axis,
                    normal: geom.basis.normal,
                    cross_segments: [
                        [geom.cross_segments[0].start, geom.cross_segments[0].end],
                        [geom.cross_segments[1].start, geom.cross_segments[1].end],
                    ],
                    extension_segments: geom
                        .extension_segments
                        .iter()
                        .map(|s| [s.start, s.end])
                        .collect(),
                });
            }

            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation: self.correlation,
                expected_operands,
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::CenterMarks {
                    style: self.active_style.clone(),
                    records,
                },
            };
            plan.validate()?;
            Ok(StepOutcomeV1::Ready { plan })
        }
    }

    fn preflight_circular_batch(
        items: &[CircularTargetInputV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if items.len() > MAX_OUTPUT_INSTANCES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                FamilyFieldV1::Selection,
                "CenterMark: selection exceeds the maximum instance limit",
                false,
            ));
        }
        let mut record_count = 0usize;
        let mut total_payload = 0usize;
        for item in items {
            record_count = record_count
                .checked_add(1 + usize::from(item.operand.component.is_some()))
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Selection,
                        "CenterMark: selection record count overflows",
                        false,
                    )
                })?;
            if record_count > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Selection,
                    "CenterMark: selection exceeds the record limit",
                    false,
                ));
            }
            let item_bytes = item.geometry.payload_bytes().ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Selection,
                    "CenterMark: geometry payload size overflows",
                    false,
                )
            })?;
            total_payload = total_payload.checked_add(item_bytes).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Selection,
                    "CenterMark: aggregate payload size overflows",
                    false,
                )
            })?;
            if total_payload > MAX_PAYLOAD_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Selection,
                    "CenterMark: selection exceeds aggregate payload limit",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn resolve_batch(
        items: &[CircularTargetInputV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<Vec<ResolvedTarget>, ErrorV1> {
        preflight_circular_batch(items, correlation)?;
        let mut resolved = Vec::with_capacity(items.len());
        for item in items {
            validate_operand(&item.operand, correlation)?;
            item.geometry.check_finite(correlation)?;
            let circle = extract_exact_circle(item.geometry.as_pure_input()).map_err(|err| {
                let retryable = err != CenterMarkError::NonFinite;
                map_pure_error(
                    err,
                    correlation,
                    retryable,
                    "CenterMark: selected geometry is not a valid circle, arc, or circular edge",
                )
            })?;
            resolved.push(ResolvedTarget {
                operand: item.operand,
                circle,
            });
        }
        Ok(resolved)
    }

    fn map_pure_error(
        err: CenterMarkError,
        correlation: Option<CorrelationV1>,
        retryable: bool,
        default_msg: &str,
    ) -> ErrorV1 {
        let (code, field, msg) = match err {
            CenterMarkError::NonFinite => (
                ErrorCodeV1::NonFinite,
                FamilyFieldV1::Selection,
                "CenterMark: circular geometry contains a non-finite number",
            ),
            CenterMarkError::DegenerateGeometry => (
                ErrorCodeV1::DegenerateGeometry,
                FamilyFieldV1::Selection,
                "CenterMark: circular geometry is degenerate",
            ),
            CenterMarkError::InvalidBasis => (
                ErrorCodeV1::InvalidBasis,
                FamilyFieldV1::Selection,
                "CenterMark: plane basis is invalid",
            ),
            CenterMarkError::InvalidNurbs => (
                ErrorCodeV1::InvalidNurbs,
                FamilyFieldV1::Selection,
                "CenterMark: NURBS curve specification is invalid",
            ),
            CenterMarkError::NonCircular => (
                ErrorCodeV1::NonCircularCurve,
                FamilyFieldV1::Selection,
                default_msg,
            ),
            CenterMarkError::InvalidStyle => (
                ErrorCodeV1::InvalidAnnotationStyle,
                FamilyFieldV1::Style,
                "CenterMark: annotation style is invalid",
            ),
        };
        ErrorV1::new(code, correlation, field, msg, retryable)
    }

    fn valid_corr_or_none(correlation: CorrelationV1) -> Option<CorrelationV1> {
        if correlation.session_id == 0
            || correlation.request_id == 0
            || correlation.document_id == [0; 16]
        {
            None
        } else {
            Some(correlation)
        }
    }

    fn stage_unique_targets(
        targets: &mut Vec<ResolvedTarget>,
        incoming: Vec<ResolvedTarget>,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let mut seen: HashSet<OperandRefV1> = targets.iter().map(|t| t.operand).collect();
        let mut record_count = 0usize;
        for t in targets.iter() {
            record_count = record_count
                .checked_add(1 + usize::from(t.operand.component.is_some()))
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Selection,
                        "CenterMark: operand record count overflows",
                        false,
                    )
                })?;
        }
        for item in incoming {
            if !seen.insert(item.operand) {
                continue;
            }
            if targets.len() >= MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Selection,
                    "CenterMark: selection exceeds the maximum instance limit",
                    false,
                ));
            }
            record_count = record_count
                .checked_add(1 + usize::from(item.operand.component.is_some()))
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Selection,
                        "CenterMark: operand record count overflows",
                        false,
                    )
                })?;
            if record_count > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Selection,
                    "CenterMark: staged operands exceed the record limit",
                    false,
                ));
            }
            targets.push(item);
        }
        Ok(())
    }

    fn validate_identity(correlation: &CorrelationV1) -> Result<(), ErrorV1> {
        if correlation.session_id == 0
            || correlation.request_id == 0
            || correlation.document_id == [0; 16]
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                None,
                FamilyFieldV1::Correlation,
                "CenterMark: correlation identity is nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operand(
        operand: &OperandRefV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if operand.object_id == [0; 16] {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                FamilyFieldV1::Operand,
                "CenterMark: operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Operand,
                    "CenterMark: component owner identity is nil",
                    false,
                ));
            }
            if component.owner_id != operand.object_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Operand,
                    "CenterMark: component owner_id disagrees with operand object_id",
                    false,
                ));
            }
            if component.kind != ComponentKindV1::Edge {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Operand,
                    "CenterMark: sub-object component must be an Edge",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn operand_records(operands: &[OperandRefV1]) -> Option<usize> {
        let mut count = 0usize;
        for op in operands {
            count = count.checked_add(1)?;
            if op.component.is_some() {
                count = count.checked_add(1)?;
            }
        }
        Some(count)
    }

    fn validate_operand_budget(
        operands: &[OperandRefV1],
        correlation: CorrelationV1,
    ) -> Result<(), ErrorV1> {
        let count = operand_records(operands).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                FamilyFieldV1::Operand,
                "CenterMark: operand count overflows",
                false,
            )
        })?;
        if count > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                FamilyFieldV1::Operand,
                "CenterMark: operand list exceeds the record limit",
                false,
            ));
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let corr = valid_corr_or_none(event.correlation);
        match &event.value {
            ParsedInputV1::Text(text) => {
                if text.len() > MAX_TEXT_BYTES {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Text,
                        "CenterMark: text exceeds the text limit",
                        false,
                    ));
                }
            }
            ParsedInputV1::Option(CenterMarkOptionV1::StyleByName(name)) => {
                if name.len() > MAX_TEXT_BYTES {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Style,
                        "CenterMark: style name exceeds the text limit",
                        false,
                    ));
                }
            }
            ParsedInputV1::Option(CenterMarkOptionV1::StyleSpec(spec)) => {
                if spec.name.len() > MAX_TEXT_BYTES {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Style,
                        "CenterMark: style name exceeds the text limit",
                        false,
                    ));
                }
                if !spec.mark_size.is_finite()
                    || !spec.center_line_extension.is_finite()
                    || !spec.gap.is_finite()
                {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Style,
                        "CenterMark: style parameter is not finite",
                        false,
                    ));
                }
            }
            ParsedInputV1::Select(ops) => {
                validate_operand_budget(ops, event.correlation)?;
                for op in ops {
                    validate_operand(op, corr)?;
                }
            }
            ParsedInputV1::SelectCircular(items) => {
                preflight_circular_batch(items, corr)?;
                for item in items {
                    validate_operand(&item.operand, corr)?;
                    item.geometry.check_finite(corr)?;
                }
            }
            ParsedInputV1::Point(pt) => {
                if !pt.iter().all(|v| v.is_finite()) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Selection,
                        "CenterMark: point is not finite",
                        false,
                    ));
                }
            }
            ParsedInputV1::Scalar(val) => {
                if !val.is_finite() {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Selection,
                        "CenterMark: scalar is not finite",
                        false,
                    ));
                }
            }
            ParsedInputV1::Enter | ParsedInputV1::Cancel | ParsedInputV1::ConfirmSelection => {}
        }
        Ok(())
    }
}
