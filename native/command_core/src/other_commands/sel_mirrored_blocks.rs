// SPDX-License-Identifier: GPL-3.0-or-later

//! Offline V1 command-state and selection planning for `SelMirroredBlocks` (#1009).
//!
//! `SelMirroredBlocks` selects every visible, unlocked block instance whose 3x3
//! linear transform has a strictly negative determinant (`det < 0.0`) and reports
//! the selection count. Hidden instances, locked instances, non-mirrored
//! instances (`det >= 0.0`, including singular `det == 0.0`), and non-instance
//! objects are skipped. It never creates or modifies geometry, never touches
//! analytic masters, and emits zero Undo records (`HistoryIntentV1::NoNewRecord`).
//!
//! # Honest Activation Boundary
//!
//! This module is an offline Rust library foundation under
//! `other_commands::sel_mirrored_blocks::v1`. Because `SelMirroredBlocks` is not
//! yet in the host Python command registry (`catalog::BASE`), production catalog
//! registration (`catalog::NATIVE`) and Python wiring are deferred to preserve
//! catalog/menubar/toolbar parity.

/// Version 1 offline Rust contract for `SelMirroredBlocks`.
pub mod v1 {
    use std::collections::{BTreeMap, BTreeSet};

    /// Supported V1 schema version for all envelopes, requests, replies, steps,
    /// plans, and errors in this module.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 resource limit: maximum total records across nested operand,
    /// component, definition, object, candidate, and selection lists.
    pub const MAX_TOTAL_RECORDS_V1: usize = 65_536;

    /// OURS V1 resource limit: maximum planned output selection instances
    /// emitted by one [`PlanV1`].
    pub const MAX_OUTPUT_INSTANCES_V1: usize = 65_536;

    /// OURS V1 derived target bound: each selected instance appears once in
    /// `expected_operands` and once in `selected_ids`, so at most
    /// `MAX_TOTAL_RECORDS_V1 / 2` (32,768) targets fit in one plan.
    pub const MAX_SELECTED_TARGETS_V1: usize = MAX_TOTAL_RECORDS_V1 / 2;

    /// OURS V1 resource limit: maximum UTF-8 byte length for any single text field.
    pub const MAX_TEXT_BYTES_V1: usize = 16_384;

    /// OURS V1 resource limit: maximum aggregate text/blob/token payload bytes
    /// across one envelope.
    pub const MAX_PAYLOAD_BYTES_V1: usize = 33_554_432;

    /// Prompt text used when `confirm_before_select` is enabled.
    pub const PROMPT_CONFIRM_SCAN: &str =
        "Select mirrored block instances (Enter to run, Cancel to abort):";

    /// Report message when zero visible, unlocked mirrored block instances exist
    /// and existing selection is preserved.
    pub const MSG_NO_MIRRORED_BLOCKS: &str =
        "No mirrored block instances found. Nothing added to the selection.";

    /// Report message when zero visible, unlocked mirrored block instances exist
    /// and `DeselectOthersBeforeSelect` clears the prior selection.
    pub const MSG_SELECTION_CLEARED: &str = "No mirrored block instances found. Selection cleared.";

    /// Fixed 16-byte object identifier (must be non-nil).
    pub type ObjectIdV1 = [u8; 16];

    /// Fixed 16-byte block definition identifier (must be non-nil).
    pub type BlockDefIdV1 = [u8; 16];

    /// Three-dimensional coordinate or vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

    const NIL_ID: [u8; 16] = [0u8; 16];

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

    /// Document object visibility and lock mode.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ObjectModeV1 {
        Normal,
        Hidden,
        Locked,
    }

    /// Row-major 4x4 transform matrix carried by a block instance snapshot.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct AffineMatrix4x4V1 {
        pub rows: [[f64; 4]; 4],
    }

    impl AffineMatrix4x4V1 {
        /// Identity 4x4 affine transform.
        pub const IDENTITY: Self = Self {
            rows: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        };

        /// Constructs a matrix from row-major `[f64; 4]` rows.
        pub const fn from_rows(rows: [[f64; 4]; 4]) -> Self {
            Self { rows }
        }

        /// Axis-aligned scale transform.
        pub const fn scale(sx: f64, sy: f64, sz: f64) -> Self {
            Self {
                rows: [
                    [sx, 0.0, 0.0, 0.0],
                    [0.0, sy, 0.0, 0.0],
                    [0.0, 0.0, sz, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                ],
            }
        }

        /// Reflection across the YZ plane (`x -> -x`).
        pub const fn mirror_yz() -> Self {
            Self::scale(-1.0, 1.0, 1.0)
        }

        /// Reflection across the XZ plane (`y -> -y`).
        pub const fn mirror_xz() -> Self {
            Self::scale(1.0, -1.0, 1.0)
        }

        /// Reflection across the XY plane (`z -> -z`).
        pub const fn mirror_xy() -> Self {
            Self::scale(1.0, 1.0, -1.0)
        }

        /// Composes `self * rhs`.
        pub fn compose(&self, rhs: &Self) -> Self {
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
            Self {
                rows: [mul_row(a0), mul_row(a1), mul_row(a2), mul_row(a3)],
            }
        }

        /// Validates finiteness, exact `[0, 0, 0, 1]` affine bottom row, and finite
        /// non-overflowing 3x3 linear determinant using error-free expansion arithmetic.
        pub fn validate_det3x3(
            &self,
            correlation: Option<CorrelationV1>,
            field: FamilyFieldV1,
        ) -> Result<f64, ErrorV1> {
            for row in &self.rows {
                for value in row {
                    if !value.is_finite() {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            field,
                            "SelMirroredBlocks: transform matrix contains non-finite value",
                            false,
                        ));
                    }
                }
            }
            let [[a, b, c, _], [d, e, f, _], [g, h, i, _], [r30, r31, r32, r33]] = self.rows;
            if r30 != 0.0 || r31 != 0.0 || r32 != 0.0 || r33 != 1.0 {
                return Err(make_error(
                    ErrorCodeV1::InvalidTransform,
                    correlation,
                    field,
                    "SelMirroredBlocks: transform bottom row must be exact [0, 0, 0, 1]",
                    false,
                ));
            }
            let overflow = || {
                make_error(
                    ErrorCodeV1::DeterminantOverflow,
                    correlation,
                    field,
                    "SelMirroredBlocks: 3x3 determinant overflowed",
                    false,
                )
            };
            let mut acc = Vec::with_capacity(32);
            accumulate_triple_product(&mut acc, a, e, i, 1.0).map_err(|()| overflow())?;
            accumulate_triple_product(&mut acc, a, f, h, -1.0).map_err(|()| overflow())?;
            accumulate_triple_product(&mut acc, b, d, i, -1.0).map_err(|()| overflow())?;
            accumulate_triple_product(&mut acc, b, f, g, 1.0).map_err(|()| overflow())?;
            accumulate_triple_product(&mut acc, c, d, h, 1.0).map_err(|()| overflow())?;
            accumulate_triple_product(&mut acc, c, e, g, -1.0).map_err(|()| overflow())?;
            compress_expansion(&mut acc).map_err(|()| overflow())?;
            let mut sum = 0.0_f64;
            for &term in &acc {
                sum += term;
                if !sum.is_finite() {
                    return Err(overflow());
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
    }

    fn two_sum(a: f64, b: f64) -> Result<(f64, f64), ()> {
        let s = a + b;
        let b_virt = s - a;
        let a_virt = s - b_virt;
        let b_err = b - b_virt;
        let a_err = a - a_virt;
        let err = a_err + b_err;
        if !s.is_finite() || !err.is_finite() {
            return Err(());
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

    fn two_prod(mut a: f64, mut b: f64) -> Result<(f64, f64), ()> {
        if a == 0.0 || b == 0.0 {
            return Ok((0.0, 0.0));
        }
        let p = a * b;
        if !p.is_finite() {
            return Err(());
        }
        const SCALE_DOWN: f64 = 1.0 / ((1u64 << 60) as f64);
        const SCALE_UP: f64 = (1u64 << 60) as f64;
        let (a_hi, a_lo) = match split_f64(a) {
            Some(pair) => pair,
            None => {
                if b.abs() > 1e200 {
                    return Err(());
                }
                a *= SCALE_DOWN;
                b *= SCALE_UP;
                split_f64(a).ok_or(())?
            }
        };
        let (b_hi, b_lo) = match split_f64(b) {
            Some(pair) => pair,
            None => {
                if a.abs() > 1e200 {
                    return Err(());
                }
                b *= SCALE_DOWN;
                let (ah, al) = split_f64(a * SCALE_UP).ok_or(())?;
                let (bh, bl) = split_f64(b).ok_or(())?;
                let err = ((ah * bh - p) + ah * bl + al * bh) + al * bl;
                if !err.is_finite() {
                    return Err(());
                }
                return Ok((p, err));
            }
        };
        let err = ((a_hi * b_hi - p) + a_hi * b_lo + a_lo * b_hi) + a_lo * b_lo;
        if !err.is_finite() {
            return Err(());
        }
        Ok((p, err))
    }

    fn grow_expansion(exp: &mut Vec<f64>, value: f64) -> Result<(), ()> {
        if value == 0.0 {
            return Ok(());
        }
        let mut q = value;
        let mut write_idx = 0usize;
        let len = exp.len();
        for read_idx in 0..len {
            let term = *exp.get(read_idx).ok_or(())?;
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

    fn compress_expansion(exp: &mut Vec<f64>) -> Result<(), ()> {
        if exp.len() <= 1 {
            return Ok(());
        }
        let n = exp.len();
        let mut q = match exp.last() {
            Some(&v) => v,
            None => return Ok(()),
        };
        let mut bottom = n - 1;
        for read_idx in (0..n - 1).rev() {
            let term = *exp.get(read_idx).ok_or(())?;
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
        let mut q = match exp.get(bottom) {
            Some(&v) => v,
            None => return Ok(()),
        };
        for read_idx in (bottom + 1)..n {
            let term = *exp.get(read_idx).ok_or(())?;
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
    ) -> Result<(), ()> {
        let sx = x * sign;
        if !sx.is_finite() {
            return Err(());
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

    /// Named block definition fact supplied in [`FamilyInputV1`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct BlockDefinitionFactV1 {
        pub id: BlockDefIdV1,
        pub name: String,
    }

    /// Document object kind discriminator.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum DocumentObjectKindV1 {
        BlockInstance {
            definition_id: BlockDefIdV1,
            transform: AffineMatrix4x4V1,
        },
        NonInstance,
    }

    /// Immutable document object snapshot row.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct DocumentObjectFactV1 {
        pub id: ObjectIdV1,
        pub revision: u64,
        pub mode: ObjectModeV1,
        pub kind: DocumentObjectKindV1,
    }

    /// Command options for `SelMirroredBlocks`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub struct SelMirroredBlocksOptionsV1 {
        pub deselect_others_before_select: bool,
        pub confirm_before_select: bool,
    }

    /// Family-specific initial snapshot for `SelMirroredBlocks`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub block_definitions: Vec<BlockDefinitionFactV1>,
        pub objects: Vec<DocumentObjectFactV1>,
        pub options: SelMirroredBlocksOptionsV1,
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

    /// Family-typed option/confirmation/cancellation actions.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyOptionActionV1 {
        ToggleDeselectOthers,
        SetDeselectOthers(bool),
        ConfirmSelection,
        Cancel,
    }

    /// Parsed user input variants accepted by [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        Family(FamilyOptionActionV1),
    }

    /// Service kind discriminator for [`ServiceCorrelationV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveMirroredBlocks,
        /// OURS: distinct service-kind discriminator for wrong-kind refusal control testing.
        UnexpectedKindControl,
    }

    /// Correlation header binding one outstanding service request to its exact reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Family-specific service request payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        ResolveMirroredBlocks {
            candidate_ids: Vec<ObjectIdV1>,
            deselect_others_before_select: bool,
        },
    }

    /// Versioned service request emitted via [`StepOutcomeV1::AwaitService`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Observed object fact returned by the block-instance resolution service.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct MirroredBlockCandidateFactV1 {
        pub id: ObjectIdV1,
        pub revision: u64,
        pub mode: ObjectModeV1,
        pub kind: DocumentObjectKindV1,
    }

    /// Family-specific service reply payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        MirroredBlocksResolved {
            candidates: Vec<MirroredBlockCandidateFactV1>,
        },
        NamedRefusal {
            error: ErrorV1,
        },
    }

    /// Versioned service reply fed back into [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Discriminated event payload for [`EventV1`].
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

    /// Prompt state while awaiting confirmation or option toggles.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyPromptV1 {
        pub prompt: String,
        pub deselect_others_before_select: bool,
        pub candidate_count: usize,
    }

    /// Declared session actions offered at an interactive prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        ConfirmSelection,
        ToggleDeselectOthers,
        Cancel,
    }

    /// Explicit no-change completion reason (no selection change, no history).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        NoMirroredBlocks { message: String },
    }

    /// Document history-record intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Family-specific immutable selection plan payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPlanV1 {
        SelectMirroredBlocks {
            selected_ids: Vec<ObjectIdV1>,
            deselect_others_before_select: bool,
            matched_count: usize,
            report: String,
        },
    }

    /// Immutable versioned execution intent. Never claims host application.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<ObjectIdV1>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    impl PlanV1 {
        /// Validates schema version, identity, non-deletion, no-Undo-record
        /// invariant, resource bounds, and operand/selection consistency.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported PlanV1 schema_version {}; expected {}",
                        self.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_correlation_identity(self.correlation, true)?;
            if !self.consume_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "SelMirroredBlocks never consumes or deletes objects",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::NoNewRecord {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "SelMirroredBlocks selection plans must use HistoryIntentV1::NoNewRecord",
                    false,
                ));
            }
            validate_operands(&self.expected_operands, corr)?;
            for op in &self.expected_operands {
                if op.component.is_some() {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::Operands,
                        "whole-object selection plan expected_operands must not carry sub-object components",
                        false,
                    ));
                }
            }

            let FamilyPlanV1::SelectMirroredBlocks {
                selected_ids,
                deselect_others_before_select,
                matched_count,
                report,
            } = &self.family;

            if *matched_count != selected_ids.len() {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Plan,
                    "matched_count must equal selected_ids.len()",
                    false,
                ));
            }
            if selected_ids.is_empty() && !*deselect_others_before_select {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Plan,
                    "empty selection without DeselectOthersBeforeSelect must emit NoChange",
                    false,
                ));
            }
            if selected_ids.len() > MAX_OUTPUT_INSTANCES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::SelectedIds,
                    format!(
                        "selected_ids count {} exceeds V1 output limit {MAX_OUTPUT_INSTANCES_V1}",
                        selected_ids.len()
                    ),
                    false,
                ));
            }
            let operand_records = count_operand_records(&self.expected_operands, corr)?;
            let total_records = checked_sum(
                &[operand_records, self.consume_ids.len(), selected_ids.len()],
                corr,
                FamilyFieldV1::Plan,
            )?;
            if total_records > MAX_TOTAL_RECORDS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    format!(
                        "plan record count {total_records} exceeds V1 limit {MAX_TOTAL_RECORDS_V1}"
                    ),
                    false,
                ));
            }
            if report.len() > MAX_TEXT_BYTES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "selection report exceeds text limit",
                    false,
                ));
            }

            let mut seen_selected = BTreeSet::new();
            for &id in selected_ids {
                if is_nil_id(id) || !seen_selected.insert(id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::SelectedIds,
                        "selected_ids must be non-nil and unique",
                        false,
                    ));
                }
            }
            let mut seen_operands = BTreeSet::new();
            for op in &self.expected_operands {
                if !seen_operands.insert(op.object_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Operands,
                        "expected_operands must not contain duplicate object IDs",
                        false,
                    ));
                }
            }
            let operand_ids: Vec<ObjectIdV1> = self
                .expected_operands
                .iter()
                .map(|op| op.object_id)
                .collect();
            if operand_ids != *selected_ids {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "expected_operands must match selected_ids in exact order",
                    false,
                ));
            }
            Ok(())
        }

        /// Verifies optimistic preconditions against the live document identity,
        /// revision, and object snapshot before applying selection on the host.
        pub fn verify_preconditions(
            &self,
            live_document_id: [u8; 16],
            live_revision: u64,
            live_objects: &[DocumentObjectFactV1],
        ) -> Result<(), ErrorV1> {
            self.validate()?;
            let corr = Some(self.correlation);
            if is_nil_id(live_document_id) || live_document_id != self.correlation.document_id {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "live document_id at acknowledgement does not match plan document_id",
                    false,
                ));
            }
            if live_revision != self.correlation.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "stale document revision {} at acknowledgement; plan requires {}",
                        live_revision, self.correlation.document_revision
                    ),
                    false,
                ));
            }

            let mut live_by_id: BTreeMap<ObjectIdV1, &DocumentObjectFactV1> = BTreeMap::new();
            for obj in live_objects {
                live_by_id.insert(obj.id, obj);
            }

            for expected in &self.expected_operands {
                let Some(live) = live_by_id.get(&expected.object_id) else {
                    return Err(make_error(
                        ErrorCodeV1::MissingObject,
                        corr,
                        FamilyFieldV1::SelectedIds,
                        "selected block instance is no longer present in the live document",
                        false,
                    ));
                };
                if live.revision != expected.revision {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Operands,
                        "selected block instance revision changed since planning",
                        false,
                    ));
                }
                if live.mode != ObjectModeV1::Normal {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::SelectedIds,
                        "selected block instance is no longer visible and unlocked",
                        false,
                    ));
                }
                match live.kind {
                    DocumentObjectKindV1::BlockInstance { transform, .. } => {
                        let det = transform.validate_det3x3(corr, FamilyFieldV1::Transform)?;
                        if !is_mirrored_determinant(det) {
                            return Err(make_error(
                                ErrorCodeV1::StaleRevision,
                                corr,
                                FamilyFieldV1::Transform,
                                "block instance is no longer mirrored in live document",
                                false,
                            ));
                        }
                    }
                    DocumentObjectKindV1::NonInstance => {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::SelectedIds,
                            "selected object is no longer a block instance",
                            false,
                        ));
                    }
                }
            }
            Ok(())
        }
    }

    /// Typed error codes for the V1 contract and `SelMirroredBlocks` family.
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
        InvalidTransform,
        DeterminantOverflow,
        MissingDefinition,
        MissingObject,
    }

    /// Typed diagnostic field locator.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        Operands,
        Frame,
        BlockDefinitions,
        Objects,
        Transform,
        Input,
        ServiceReply,
        Plan,
        SelectedIds,
        ConsumeIds,
        HistoryIntent,
        Session,
    }

    /// Versioned structured error payload.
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
    struct CandidateFact {
        id: ObjectIdV1,
        revision: u64,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct PendingService {
        correlation: ServiceCorrelationV1,
        expected_ids: Vec<ObjectIdV1>,
        deselect_others_before_select: bool,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Phase {
        AwaitInput,
        AwaitService(PendingService),
        Closed,
    }

    /// Independent offline command-state and selection planner for `SelMirroredBlocks`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        deselect_others_before_select: bool,
        definition_ids: BTreeSet<BlockDefIdV1>,
        candidates: Vec<CandidateFact>,
        phase: Phase,
    }

    impl Session {
        /// Validates the complete initial snapshot and evaluates `SelMirroredBlocks`.
        ///
        /// When `options.confirm_before_select` is `false` (standard zero-prompt
        /// command behavior), finishes immediately with [`StepOutcomeV1::Ready`]
        /// or [`StepOutcomeV1::NoChange`]. When `true`, enters [`StepOutcomeV1::AwaitInput`]
        /// so options can be toggled, confirmed into [`StepOutcomeV1::AwaitService`],
        /// or cancelled at any prompt with zero Undo records.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let corr = Some(input.correlation);
            if input.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported InputV1 schema_version {}; expected {}",
                        input.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_correlation_identity(input.correlation, false)?;
            if input.correlation.request_id != 1 {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "begin requires request_id 1, got {}",
                        input.correlation.request_id
                    ),
                    false,
                ));
            }
            if let Some(frame) = &input.frame {
                validate_frame(frame, corr)?;
            }

            let operand_records = count_operand_records(&input.operands, corr)?;
            let total_records = checked_sum(
                &[
                    operand_records,
                    input.family.block_definitions.len(),
                    input.family.objects.len(),
                ],
                corr,
                FamilyFieldV1::Input,
            )?;
            if total_records > MAX_TOTAL_RECORDS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Input,
                    format!(
                        "input record count {total_records} exceeds V1 limit {MAX_TOTAL_RECORDS_V1}"
                    ),
                    false,
                ));
            }
            validate_operands(&input.operands, corr)?;

            let mut definition_ids = BTreeSet::new();
            let mut payload_bytes: usize = 0;
            for def in &input.family.block_definitions {
                if is_nil_id(def.id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::BlockDefinitions,
                        "block definition id must be non-nil",
                        false,
                    ));
                }
                if def.name.trim().is_empty()
                    || def.name.len() > MAX_TEXT_BYTES_V1
                    || def.name.contains('\0')
                {
                    return Err(make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::BlockDefinitions,
                        "block definition name must be non-empty, NUL-free, and within text limit",
                        false,
                    ));
                }
                payload_bytes = payload_bytes.checked_add(def.name.len()).ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::BlockDefinitions,
                        "aggregate payload byte count overflow",
                        false,
                    )
                })?;
                if payload_bytes > MAX_PAYLOAD_BYTES_V1 {
                    return Err(make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::BlockDefinitions,
                        "aggregate payload bytes exceed V1 limit",
                        false,
                    ));
                }
                if !definition_ids.insert(def.id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::BlockDefinitions,
                        "duplicate block definition id in snapshot",
                        false,
                    ));
                }
            }

            let mut seen_object_ids = BTreeSet::new();
            let mut candidates = Vec::new();
            for obj in &input.family.objects {
                if is_nil_id(obj.id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Objects,
                        "document object id must be non-nil",
                        false,
                    ));
                }
                if !seen_object_ids.insert(obj.id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Objects,
                        "duplicate document object id in snapshot",
                        false,
                    ));
                }
                if let DocumentObjectKindV1::BlockInstance {
                    definition_id,
                    transform,
                } = obj.kind
                {
                    if is_nil_id(definition_id) {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Objects,
                            "block instance definition_id must be non-nil",
                            false,
                        ));
                    }
                    if !definition_ids.contains(&definition_id) {
                        return Err(make_error(
                            ErrorCodeV1::MissingDefinition,
                            corr,
                            FamilyFieldV1::Objects,
                            "block instance references missing block definition",
                            false,
                        ));
                    }
                    let det = transform.validate_det3x3(corr, FamilyFieldV1::Transform)?;
                    if obj.mode == ObjectModeV1::Normal && is_mirrored_determinant(det) {
                        candidates.push(CandidateFact {
                            id: obj.id,
                            revision: obj.revision,
                        });
                    }
                }
            }

            if candidates.len() > MAX_SELECTED_TARGETS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::SelectedIds,
                    format!(
                        "matched mirrored block count {} exceeds V1 target limit {MAX_SELECTED_TARGETS_V1}",
                        candidates.len()
                    ),
                    false,
                ));
            }

            let deselect = input.family.options.deselect_others_before_select;
            let mut session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                deselect_others_before_select: deselect,
                definition_ids,
                candidates,
                phase: Phase::Closed,
            };

            if input.family.options.confirm_before_select {
                session.phase = Phase::AwaitInput;
                let step = StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: input.correlation,
                    outcome: StepOutcomeV1::AwaitInput {
                        prompt: session.prompt_snapshot(),
                        diagnostic: None,
                        actions: default_actions(),
                    },
                };
                return Ok((session, step));
            }

            let outcome = build_terminal_outcome(
                input.correlation,
                &session.candidates,
                session.deselect_others_before_select,
            )?;
            Ok((
                session,
                StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: input.correlation,
                    outcome,
                },
            ))
        }

        /// Advances the session by one parsed user input or correlated service reply.
        /// Rejected events leave the session and request watermark unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if matches!(self.phase, Phase::Closed) {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Session,
                    "SelMirroredBlocks session is already complete",
                    false,
                ));
            }

            if event.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported EventV1 schema_version {}; expected {}",
                        event.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_event_value(&event.value, Some(event.correlation))?;

            if event.correlation.session_id == 0 || is_nil_id(event.correlation.document_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    "event correlation requires nonzero session_id and non-nil document_id",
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
                    "event session_id or document_id does not match this session",
                    false,
                ));
            }
            if event.correlation.document_revision != self.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    format!(
                        "event document_revision {} does not match session revision {}",
                        event.correlation.document_revision, self.document_revision
                    ),
                    false,
                ));
            }

            let expected_request_id = self.last_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    "request_id counter overflow",
                    false,
                )
            })?;
            if event.correlation.request_id <= self.last_request_id {
                return Err(make_error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    format!(
                        "duplicate or already-accepted request_id {} (watermark {})",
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
                        "expected next request_id {}, got {}",
                        expected_request_id, event.correlation.request_id
                    ),
                    false,
                ));
            }

            match event.value {
                EventValueV1::Parsed(parsed) => self.handle_parsed(event.correlation, parsed),
                EventValueV1::ServiceReply(reply) => {
                    self.handle_service_reply(event.correlation, reply)
                }
            }
        }

        /// True once the session has reached a terminal outcome.
        pub fn is_closed(&self) -> bool {
            matches!(self.phase, Phase::Closed)
        }

        /// Returns the last accepted request ID watermark.
        pub const fn last_request_id(&self) -> u64 {
            self.last_request_id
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
                prompt: PROMPT_CONFIRM_SCAN.to_string(),
                deselect_others_before_select: self.deselect_others_before_select,
                candidate_count: self.candidates.len(),
            }
        }

        fn handle_parsed(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            if matches!(self.phase, Phase::AwaitService(_)) {
                return match parsed {
                    ParsedInputV1::Cancel | ParsedInputV1::Family(FamilyOptionActionV1::Cancel) => {
                        self.last_request_id = correlation.request_id;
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
                        "session is awaiting service reply; only the reply or Cancel is accepted",
                        false,
                    )),
                };
            }

            if !matches!(self.phase, Phase::AwaitInput) {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(correlation),
                    FamilyFieldV1::Session,
                    "session is not awaiting input",
                    false,
                ));
            }

            match parsed {
                ParsedInputV1::Cancel | ParsedInputV1::Family(FamilyOptionActionV1::Cancel) => {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    })
                }
                ParsedInputV1::Family(FamilyOptionActionV1::ToggleDeselectOthers) => {
                    self.deselect_others_before_select = !self.deselect_others_before_select;
                    self.last_request_id = correlation.request_id;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.prompt_snapshot(),
                            diagnostic: None,
                            actions: default_actions(),
                        },
                    })
                }
                ParsedInputV1::Family(FamilyOptionActionV1::SetDeselectOthers(value)) => {
                    self.deselect_others_before_select = value;
                    self.last_request_id = correlation.request_id;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.prompt_snapshot(),
                            diagnostic: None,
                            actions: default_actions(),
                        },
                    })
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection) => {
                    let service_request_id = self.next_service_request_id;
                    let next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Session,
                            "service_request_id counter overflow",
                            false,
                        )
                    })?;
                    let candidate_ids: Vec<ObjectIdV1> =
                        self.candidates.iter().map(|c| c.id).collect();
                    let service_corr = ServiceCorrelationV1 {
                        session_id: self.session_id,
                        service_request_id,
                        document_id: self.document_id,
                        base_revision: self.document_revision,
                        kind: FamilyServiceKindV1::ResolveMirroredBlocks,
                    };
                    let request = ServiceRequestV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: service_corr,
                        request: FamilyServiceRequestV1::ResolveMirroredBlocks {
                            candidate_ids: candidate_ids.clone(),
                            deselect_others_before_select: self.deselect_others_before_select,
                        },
                    };
                    self.next_service_request_id = next_service_id;
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::AwaitService(PendingService {
                        correlation: service_corr,
                        expected_ids: candidate_ids,
                        deselect_others_before_select: self.deselect_others_before_select,
                    });
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitService { request },
                    })
                }
                ParsedInputV1::Point(_)
                | ParsedInputV1::Scalar(_)
                | ParsedInputV1::Text(_)
                | ParsedInputV1::Select(_) => {
                    self.last_request_id = correlation.request_id;
                    let diagnostic = make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::Input,
                        "SelMirroredBlocks: expected Enter/ConfirmSelection, option toggle, or Cancel",
                        true,
                    );
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.prompt_snapshot(),
                            diagnostic: Some(diagnostic),
                            actions: default_actions(),
                        },
                    })
                }
            }
        }

        fn handle_service_reply(
            &mut self,
            correlation: CorrelationV1,
            reply: ServiceReplyV1,
        ) -> Result<StepV1, ErrorV1> {
            let pending = match &self.phase {
                Phase::AwaitService(pending) => pending.clone(),
                Phase::AwaitInput | Phase::Closed => {
                    return Err(make_error(
                        ErrorCodeV1::UnexpectedService,
                        Some(correlation),
                        FamilyFieldV1::ServiceReply,
                        "unsolicited service reply while no service request is pending",
                        false,
                    ));
                }
            };

            if reply.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(correlation),
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported ServiceReplyV1 schema_version {}; expected {}",
                        reply.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            if reply.correlation.session_id == 0 || is_nil_id(reply.correlation.document_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "service reply correlation requires nonzero session_id and non-nil document_id",
                    false,
                ));
            }
            if reply.correlation.session_id != pending.correlation.session_id
                || reply.correlation.document_id != pending.correlation.document_id
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "service reply session_id or document_id mismatch",
                    false,
                ));
            }
            if reply.correlation.base_revision != pending.correlation.base_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "service reply base_revision is stale",
                    false,
                ));
            }
            if reply.correlation.service_request_id != pending.correlation.service_request_id
                || reply.correlation.kind != pending.correlation.kind
            {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "service reply correlation does not match pending request",
                    false,
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal { error } => {
                    if error.schema_version != SCHEMA_VERSION_V1 {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedVersion,
                            Some(correlation),
                            FamilyFieldV1::ServiceReply,
                            "named refusal error has unsupported schema_version",
                            false,
                        ));
                    }
                    if let Some(err_corr) = error.correlation {
                        if err_corr.session_id != self.session_id
                            || err_corr.document_id != self.document_id
                        {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "named refusal correlation belongs to another session or document",
                                false,
                            ));
                        }
                    }
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Refused {
                            error,
                            terminal: true,
                        },
                    })
                }
                FamilyServiceResultV1::MirroredBlocksResolved { candidates } => {
                    let mut seen = BTreeSet::new();
                    let mut resolved = Vec::with_capacity(candidates.len());
                    for item in &candidates {
                        if is_nil_id(item.id) || !seen.insert(item.id) {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "resolved candidate IDs must be non-nil and unique",
                                false,
                            ));
                        }
                        if item.mode != ObjectModeV1::Normal {
                            return Err(make_error(
                                ErrorCodeV1::StaleRevision,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "resolved block instance is hidden or locked in live snapshot",
                                false,
                            ));
                        }
                        match item.kind {
                            DocumentObjectKindV1::BlockInstance {
                                definition_id,
                                transform,
                            } => {
                                if is_nil_id(definition_id)
                                    || !self.definition_ids.contains(&definition_id)
                                {
                                    return Err(make_error(
                                        ErrorCodeV1::MissingDefinition,
                                        Some(correlation),
                                        FamilyFieldV1::ServiceReply,
                                        "resolved block instance references unknown definition",
                                        false,
                                    ));
                                }
                                let det = transform
                                    .validate_det3x3(Some(correlation), FamilyFieldV1::Transform)?;
                                if !is_mirrored_determinant(det) {
                                    return Err(make_error(
                                        ErrorCodeV1::StaleRevision,
                                        Some(correlation),
                                        FamilyFieldV1::Transform,
                                        "resolved block instance is no longer mirrored",
                                        false,
                                    ));
                                }
                            }
                            DocumentObjectKindV1::NonInstance => {
                                return Err(make_error(
                                    ErrorCodeV1::StaleRevision,
                                    Some(correlation),
                                    FamilyFieldV1::ServiceReply,
                                    "resolved object is not a block instance",
                                    false,
                                ));
                            }
                        }
                        resolved.push(CandidateFact {
                            id: item.id,
                            revision: item.revision,
                        });
                    }
                    let resolved_ids: Vec<ObjectIdV1> = resolved.iter().map(|c| c.id).collect();
                    if resolved_ids != pending.expected_ids {
                        return Err(make_error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(correlation),
                            FamilyFieldV1::ServiceReply,
                            "resolved candidate IDs do not match requested candidate IDs",
                            false,
                        ));
                    }

                    let outcome = build_terminal_outcome(
                        correlation,
                        &resolved,
                        pending.deselect_others_before_select,
                    )?;
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome,
                    })
                }
            }
        }
    }

    /// Typed session transition outcome.
    #[derive(Clone, Debug, PartialEq, Eq)]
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

    /// Versioned step returned by [`Session::begin`] and [`Session::feed`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    fn build_terminal_outcome(
        correlation: CorrelationV1,
        candidates: &[CandidateFact],
        deselect_others_before_select: bool,
    ) -> Result<StepOutcomeV1, ErrorV1> {
        if candidates.is_empty() && !deselect_others_before_select {
            return Ok(StepOutcomeV1::NoChange {
                reason: FamilyNoChangeV1::NoMirroredBlocks {
                    message: MSG_NO_MIRRORED_BLOCKS.to_string(),
                },
            });
        }
        let selected_ids: Vec<ObjectIdV1> = candidates.iter().map(|c| c.id).collect();
        let expected_operands: Vec<OperandRefV1> = candidates
            .iter()
            .map(|c| OperandRefV1 {
                object_id: c.id,
                revision: c.revision,
                component: None,
            })
            .collect();
        let matched_count = selected_ids.len();
        let report = format_report(matched_count, deselect_others_before_select);
        let plan = PlanV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation,
            expected_operands,
            consume_ids: Vec::new(),
            history_intent: HistoryIntentV1::NoNewRecord,
            family: FamilyPlanV1::SelectMirroredBlocks {
                selected_ids,
                deselect_others_before_select,
                matched_count,
                report,
            },
        };
        plan.validate()?;
        Ok(StepOutcomeV1::Ready { plan })
    }

    fn format_report(count: usize, deselect_others_before_select: bool) -> String {
        if count == 0 {
            if deselect_others_before_select {
                return MSG_SELECTION_CLEARED.to_string();
            }
            return MSG_NO_MIRRORED_BLOCKS.to_string();
        }
        let noun = if count == 1 {
            "mirrored block instance"
        } else {
            "mirrored block instances"
        };
        format!("{count} {noun} selected.")
    }

    fn default_actions() -> Vec<ActionV1> {
        vec![
            ActionV1::ConfirmSelection,
            ActionV1::ToggleDeselectOthers,
            ActionV1::Cancel,
        ]
    }

    fn is_nil_id(id: [u8; 16]) -> bool {
        id == NIL_ID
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

    fn validate_correlation_identity(
        correlation: CorrelationV1,
        require_nonzero_request: bool,
    ) -> Result<(), ErrorV1> {
        if correlation.session_id == 0 || is_nil_id(correlation.document_id) {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                Some(correlation),
                FamilyFieldV1::Correlation,
                "correlation requires nonzero session_id and non-nil document_id",
                false,
            ));
        }
        if require_nonzero_request && correlation.request_id == 0 {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                Some(correlation),
                FamilyFieldV1::Correlation,
                "correlation requires nonzero request_id",
                false,
            ));
        }
        Ok(())
    }

    fn validate_frame(
        frame: &CPlaneFrameV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let coords = [frame.origin, frame.x_axis, frame.y_axis, frame.z_axis];
        if !coords.iter().flatten().all(|v| v.is_finite()) {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                correlation,
                FamilyFieldV1::Frame,
                "CPlane frame contains non-finite coordinate",
                false,
            ));
        }
        Ok(())
    }

    fn count_operand_records(
        operands: &[OperandRefV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let mut count = 0usize;
        for op in operands {
            count = count.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Operands,
                    "operand record count overflow",
                    false,
                )
            })?;
            if op.component.is_some() {
                count = count.checked_add(1).ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Operands,
                        "component record count overflow",
                        false,
                    )
                })?;
            }
        }
        Ok(count)
    }

    fn checked_sum(
        parts: &[usize],
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<usize, ErrorV1> {
        let mut total = 0usize;
        for &part in parts {
            total = total.checked_add(part).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    field,
                    "record count overflow",
                    false,
                )
            })?;
        }
        Ok(total)
    }

    fn validate_operands(
        operands: &[OperandRefV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        for op in operands {
            if is_nil_id(op.object_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Operands,
                    "operand object_id must be non-nil",
                    false,
                ));
            }
            if let Some(component) = &op.component {
                if is_nil_id(component.owner_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        correlation,
                        FamilyFieldV1::Operands,
                        "operand component owner_id must be non-nil",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_event_value(
        value: &EventValueV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        match value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Point(pt) => {
                    if !pt.iter().all(|v| v.is_finite()) {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Input,
                            "parsed point contains non-finite coordinate",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Scalar(v) => {
                    if !v.is_finite() {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Input,
                            "parsed scalar is non-finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Text(text) => {
                    if text.len() > MAX_TEXT_BYTES_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Input,
                            "parsed text exceeds V1 byte limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    let count = count_operand_records(operands, correlation)?;
                    if count > MAX_TOTAL_RECORDS_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Operands,
                            "selection operands exceed V1 record limit",
                            false,
                        ));
                    }
                    validate_operands(operands, correlation)?;
                }
                ParsedInputV1::Enter | ParsedInputV1::Cancel | ParsedInputV1::Family(_) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if let FamilyServiceResultV1::MirroredBlocksResolved { candidates } = &reply.result
                {
                    if candidates.len() > MAX_SELECTED_TARGETS_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::ServiceReply,
                            "service reply candidates exceed V1 target limit",
                            false,
                        ));
                    }
                    for item in candidates {
                        if let DocumentObjectKindV1::BlockInstance { transform, .. } = item.kind {
                            let _ =
                                transform.validate_det3x3(correlation, FamilyFieldV1::Transform)?;
                        }
                    }
                } else if let FamilyServiceResultV1::NamedRefusal { error } = &reply.result {
                    if error.diagnostic.len() > MAX_TEXT_BYTES_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::ServiceReply,
                            "named refusal diagnostic exceeds V1 text limit",
                            false,
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}
