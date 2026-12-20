//! OURS: bounded, read-only receipt timeline derived from native lifecycle transitions.
//! Separates provider intent (staged/reviewed/consumed) from publisher-confirmed
//! document mutations and historical local export outcomes. Never carries live
//! authority, file paths, images, provider narration, or secret bytes.

use crate::{catalog, export_action, file_action, modeling, resume_capsule};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::VecDeque;

pub const SCHEMA: &str = "narwhal.ai.receipt_timeline.v1";
pub const MAX_EVENTS: usize = 32;
pub const MAX_BYTES: usize = 16_384;
/// Leave headroom for ToolResult framing so a full 32-event timeline also fits
/// inside Conversation::results()'s 16,384-byte tool_result_budget.
const SNAPSHOT_BUDGET_BYTES: usize = 16_000;
const MAX_OBJECT_IDS_PER_EVENT: usize = 16;
const MAX_CALL_ID_BYTES: usize = 96;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventCategory {
    Modeling,
    Export,
    FileAction,
    Session,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineState {
    Staged,
    Reviewed,
    Unconfirmed,
    PublisherConfirmed,
    Refused,
    Cancelled,
    Exported,
    Completed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModelingTransition {
    pub call_id: String,
    pub state: modeling::State,
    pub confirmed: bool,
    pub transition: &'static str,
    pub code: Option<&'static str>,
    pub object_ids: Vec<String>,
    pub undo_performed: bool,
    pub undo_serial: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExportTransition {
    pub call_id: String,
    pub outcome: export_action::Outcome,
    pub format: export_action::Format,
    pub object_ids: Vec<String>,
    pub file_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileActionTransition {
    pub call_id: String,
    pub kind: file_action::FileActionKind,
    pub outcome: file_action::Outcome,
    pub file_bytes: u64,
    pub object_count: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimelineEvent {
    pub sequence: u64,
    pub category: EventCategory,
    pub state: TimelineState,
    pub transition: String,
    pub call_id: String,
    pub committed: bool,
    pub exported: bool,
    pub historical: bool,
    pub document_mutated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub object_ids: Vec<String>,
    pub object_count: usize,
    pub undo_performed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undo_serial: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export_format: Option<export_action::Format>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_bytes: Option<u64>,
}

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {},
        "additionalProperties": false
    })
}

pub fn validate_arguments(args: &Map<String, Value>) -> Result<(), &'static str> {
    if args.is_empty() {
        Ok(())
    } else {
        Err("invalid_receipt_timeline_arguments")
    }
}

/// Project a native modeling gate state onto the public timeline state and
/// whether a document mutation is publisher-confirmed committed.
///
/// `State::Consumed` means the host took the ticket for publication, NOT that
/// publication succeeded; it MUST remain unconfirmed (`committed == false`)
/// until `Gate::publication` validates a confirmed host reply.
pub(crate) fn project_modeling_state(
    state: modeling::State,
    confirmed: bool,
) -> (TimelineState, bool) {
    match state {
        modeling::State::Awaiting => (TimelineState::Staged, false),
        modeling::State::Approved => (TimelineState::Reviewed, false),
        modeling::State::Consumed => (TimelineState::Unconfirmed, false),
        modeling::State::Finished => {
            if confirmed {
                (TimelineState::PublisherConfirmed, true)
            } else {
                (TimelineState::Refused, false)
            }
        }
    }
}

fn sanitize_call_id(raw: &str) -> String {
    let valid = !raw.is_empty()
        && raw.len() <= MAX_CALL_ID_BYTES
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if valid {
        raw.to_owned()
    } else {
        "redacted".to_owned()
    }
}

fn sanitize_object_ids(ids: &[String]) -> (Vec<String>, usize) {
    let mut out = Vec::new();
    let mut total = 0usize;
    for id in ids {
        if catalog::uuid(id) {
            let lowered = id.to_ascii_lowercase();
            if !out.contains(&lowered) {
                total += 1;
                if out.len() < MAX_OBJECT_IDS_PER_EVENT {
                    out.push(lowered);
                }
            }
        }
    }
    (out, total)
}

fn export_outcome_code(outcome: export_action::Outcome) -> &'static str {
    match outcome {
        export_action::Outcome::Exported => "exported",
        export_action::Outcome::Declined => "declined",
        export_action::Outcome::Unavailable => "unavailable",
        export_action::Outcome::StaleContext => "stale_context",
        export_action::Outcome::ExistingDestination => "existing_destination",
        export_action::Outcome::Failed => "failed",
    }
}

fn export_transition_label(outcome: export_action::Outcome) -> &'static str {
    match outcome {
        export_action::Outcome::Exported => "export_exported",
        export_action::Outcome::Declined => "export_declined",
        export_action::Outcome::Unavailable => "export_unavailable",
        export_action::Outcome::StaleContext => "export_stale_context",
        export_action::Outcome::ExistingDestination => "export_existing_destination",
        export_action::Outcome::Failed => "export_failed",
    }
}

#[derive(Default)]
pub struct Timeline {
    sequence: u64,
    dropped_count: u64,
    events: VecDeque<TimelineEvent>,
}

impl Timeline {
    pub fn clear(&mut self) {
        self.sequence = 0;
        self.dropped_count = 0;
        self.events.clear();
    }

    pub(crate) fn record_modeling(&mut self, event: ModelingTransition) {
        let (state, committed) = project_modeling_state(event.state, event.confirmed);
        let (object_ids, object_count) = sanitize_object_ids(&event.object_ids);
        let document_mutated = committed;
        let undo_performed = committed && event.undo_performed;
        let undo_serial = if committed { event.undo_serial } else { None };
        self.push_event(
            EventCategory::Modeling,
            state,
            event.transition,
            &event.call_id,
            committed,
            false,
            false,
            document_mutated,
            event.code,
            object_ids,
            object_count,
            undo_performed,
            undo_serial,
            None,
            None,
        );
    }

    pub(crate) fn record_modeling_refusal(&mut self, call_id: &str, code: &'static str) {
        self.push_event(
            EventCategory::Modeling,
            TimelineState::Refused,
            "refused",
            call_id,
            false,
            false,
            false,
            false,
            Some(code),
            Vec::new(),
            0,
            false,
            None,
            None,
            None,
        );
    }

    pub(crate) fn record_export(&mut self, event: ExportTransition) {
        let exported = event.outcome == export_action::Outcome::Exported;
        let state = if exported {
            TimelineState::Exported
        } else {
            TimelineState::Refused
        };
        let (object_ids, object_count) = sanitize_object_ids(&event.object_ids);
        let file_bytes = if exported { event.file_bytes } else { 0 };
        self.push_event(
            EventCategory::Export,
            state,
            export_transition_label(event.outcome),
            &event.call_id,
            false,
            exported,
            false,
            false,
            Some(export_outcome_code(event.outcome)),
            object_ids,
            object_count,
            false,
            None,
            Some(event.format),
            Some(file_bytes),
        );
    }

    pub(crate) fn record_file_action(&mut self, event: FileActionTransition) {
        let completed = event.outcome == file_action::Outcome::Completed;
        let state = if completed {
            TimelineState::Completed
        } else if event.outcome == file_action::Outcome::Canceled {
            TimelineState::Cancelled
        } else {
            TimelineState::Refused
        };
        let document_mutated = completed
            && matches!(
                event.kind,
                file_action::FileActionKind::Open | file_action::FileActionKind::Import
            );
        let transition = match event.kind {
            file_action::FileActionKind::Save => "file_save",
            file_action::FileActionKind::SaveAs => "file_save_as",
            file_action::FileActionKind::Open => "file_open",
            file_action::FileActionKind::Import => "file_import",
        };
        self.push_event(
            EventCategory::FileAction,
            state,
            transition,
            &event.call_id,
            document_mutated,
            false,
            false,
            document_mutated,
            Some(event.outcome.code()),
            Vec::new(),
            event.object_count as usize,
            false,
            None,
            None,
            (event.file_bytes > 0).then_some(event.file_bytes),
        );
    }

    pub(crate) fn record_cancelled(&mut self, call_ids: Vec<String>) {
        if call_ids.is_empty() {
            self.push_event(
                EventCategory::Session,
                TimelineState::Cancelled,
                "cancelled",
                "session",
                false,
                false,
                false,
                false,
                Some("cancelled"),
                Vec::new(),
                0,
                false,
                None,
                None,
                None,
            );
            return;
        }
        for call_id in call_ids {
            self.push_event(
                EventCategory::Session,
                TimelineState::Cancelled,
                "cancelled",
                &call_id,
                false,
                false,
                false,
                false,
                Some("cancelled"),
                Vec::new(),
                0,
                false,
                None,
                None,
                None,
            );
        }
    }

    /// Populate historical sanitized receipts from a validated resume capsule.
    /// Never reconstructs pending tickets or live authority.
    pub(crate) fn seed_resumed_receipts(&mut self, receipts: &[resume_capsule::ReceiptProvenance]) {
        for receipt in receipts {
            let (object_ids, object_count) = sanitize_object_ids(&receipt.object_ids);
            match receipt.source {
                resume_capsule::ReceiptSource::LocalExport => {
                    let exported = receipt.confirmed;
                    let state = if exported {
                        TimelineState::Exported
                    } else {
                        TimelineState::Refused
                    };
                    self.push_event(
                        EventCategory::Export,
                        state,
                        "resumed_receipt",
                        &receipt.call_id,
                        false,
                        exported,
                        true,
                        false,
                        Some(if exported { "exported" } else { "not_exported" }),
                        object_ids,
                        object_count,
                        false,
                        None,
                        None,
                        None,
                    );
                }
                resume_capsule::ReceiptSource::LocalFileAction => {
                    let completed = receipt.confirmed;
                    let state = if completed {
                        TimelineState::Completed
                    } else {
                        TimelineState::Refused
                    };
                    let document_mutated = completed && receipt.applied;
                    self.push_event(
                        EventCategory::FileAction,
                        state,
                        "resumed_receipt",
                        &receipt.call_id,
                        document_mutated,
                        false,
                        true,
                        document_mutated,
                        Some(if completed {
                            "completed"
                        } else {
                            "not_completed"
                        }),
                        object_ids,
                        object_count,
                        false,
                        None,
                        None,
                        None,
                    );
                }
                resume_capsule::ReceiptSource::ModelingPublication
                | resume_capsule::ReceiptSource::BoxVerification
                | resume_capsule::ReceiptSource::AcceptedReview => {
                    let committed = receipt.applied && receipt.confirmed;
                    let state = if committed {
                        TimelineState::PublisherConfirmed
                    } else {
                        TimelineState::Refused
                    };
                    self.push_event(
                        EventCategory::Modeling,
                        state,
                        "resumed_receipt",
                        &receipt.call_id,
                        committed,
                        false,
                        true,
                        committed,
                        None,
                        object_ids,
                        object_count,
                        committed && receipt.undo_performed,
                        if committed { receipt.undo_serial } else { None },
                        None,
                        None,
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_event(
        &mut self,
        category: EventCategory,
        state: TimelineState,
        transition: &'static str,
        call_id: &str,
        committed: bool,
        exported: bool,
        historical: bool,
        document_mutated: bool,
        code: Option<&'static str>,
        object_ids: Vec<String>,
        object_count: usize,
        undo_performed: bool,
        undo_serial: Option<u64>,
        export_format: Option<export_action::Format>,
        file_bytes: Option<u64>,
    ) {
        self.sequence = self.sequence.saturating_add(1);
        self.events.push_back(TimelineEvent {
            sequence: self.sequence,
            category,
            state,
            transition: transition.to_owned(),
            call_id: sanitize_call_id(call_id),
            committed,
            exported,
            historical,
            document_mutated,
            code: code.map(str::to_owned),
            object_ids,
            object_count,
            undo_performed,
            undo_serial,
            export_format,
            file_bytes,
        });
        self.enforce_bounds();
    }

    fn enforce_bounds(&mut self) {
        while self.events.len() > MAX_EVENTS
            || self.encoded_snapshot_bytes() > SNAPSHOT_BUDGET_BYTES
        {
            if self.events.pop_front().is_none() {
                break;
            }
            self.dropped_count = self.dropped_count.saturating_add(1);
        }
    }

    fn encoded_snapshot_bytes(&self) -> usize {
        // Measure with worst-case flags/counts so the live snapshot never exceeds MAX_BYTES.
        serde_json::to_vec(&self.snapshot(true, MAX_EVENTS))
            .map(|bytes| bytes.len())
            .unwrap_or(MAX_BYTES + 1)
    }

    pub fn snapshot(&self, live_authority: bool, unconfirmed_count: usize) -> Value {
        let committed_count = self.events.iter().filter(|e| e.committed).count();
        let exported_count = self.events.iter().filter(|e| e.exported).count();
        let last_state = self.events.back().map(|e| e.state);
        json!({
            "schema": SCHEMA,
            "read_only": true,
            "derived_from": "native_lifecycle_transitions",
            "max_events": MAX_EVENTS,
            "max_bytes": MAX_BYTES,
            "dropped_count": self.dropped_count,
            "event_count": self.events.len(),
            "committed_count": committed_count,
            "exported_count": exported_count,
            "unconfirmed_count": unconfirmed_count,
            "live_authority": live_authority,
            "last_state": last_state,
            "events": self.events,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uid(n: usize) -> String {
        format!("00000000-0000-0000-0000-{n:012x}")
    }

    #[test]
    fn schema_and_argument_validation_reject_unknown_fields() {
        let s = schema();
        assert_eq!(s["type"], "object");
        assert_eq!(s["additionalProperties"], false);
        assert!(validate_arguments(&Map::new()).is_ok());
        let mut extra = Map::new();
        extra.insert("path".into(), json!("/private/secret"));
        assert_eq!(
            validate_arguments(&extra),
            Err("invalid_receipt_timeline_arguments")
        );
    }

    #[test]
    fn projection_separates_intent_and_consumed_from_committed() {
        assert_eq!(
            project_modeling_state(modeling::State::Awaiting, false),
            (TimelineState::Staged, false)
        );
        assert_eq!(
            project_modeling_state(modeling::State::Approved, false),
            (TimelineState::Reviewed, false)
        );
        assert_eq!(
            project_modeling_state(modeling::State::Consumed, false),
            (TimelineState::Unconfirmed, false)
        );
        assert_eq!(
            project_modeling_state(modeling::State::Consumed, true),
            (TimelineState::Unconfirmed, false)
        );
        assert_eq!(
            project_modeling_state(modeling::State::Finished, false),
            (TimelineState::Refused, false)
        );
        assert_eq!(
            project_modeling_state(modeling::State::Finished, true),
            (TimelineState::PublisherConfirmed, true)
        );
    }

    #[test]
    fn bounds_enforce_32_events_and_16kib_with_explicit_dropped_count() {
        let mut tl = Timeline::default();
        for i in 0..40 {
            tl.record_modeling(ModelingTransition {
                call_id: format!("call_{i}"),
                state: modeling::State::Awaiting,
                confirmed: false,
                transition: "staged",
                code: None,
                object_ids: Vec::new(),
                undo_performed: false,
                undo_serial: None,
            });
        }
        let snap = tl.snapshot(false, 0);
        assert_eq!(snap["event_count"], 32);
        assert_eq!(snap["dropped_count"], 8);
        assert!(serde_json::to_vec(&snap).unwrap().len() <= MAX_BYTES);

        // Stress byte budget with 16 UUIDs per event across 32 events.
        let mut big = Timeline::default();
        for i in 0..32 {
            let ids: Vec<String> = (0..16).map(|j| uid(i * 100 + j + 1)).collect();
            big.record_modeling(ModelingTransition {
                call_id: format!("big_{i:02}"),
                state: modeling::State::Finished,
                confirmed: true,
                transition: "publisher_confirmed",
                code: None,
                object_ids: ids,
                undo_performed: false,
                undo_serial: Some((i + 1) as u64),
            });
        }
        let big_snap = big.snapshot(false, 0);
        let bytes = serde_json::to_vec(&big_snap).unwrap().len();
        assert!(bytes <= MAX_BYTES, "snapshot exceeded 16 KiB: {bytes}");
        assert!(big_snap["dropped_count"].as_u64().unwrap() > 0);
    }

    #[test]
    fn call_id_and_object_id_sanitization_never_leaks_paths_or_secrets() {
        let mut tl = Timeline::default();
        tl.record_modeling_refusal("/etc/passwd?token=secret", "modeling_rejected");
        let snap = tl.snapshot(false, 0);
        let encoded = serde_json::to_string(&snap).unwrap();
        assert!(!encoded.contains("/etc/passwd"));
        assert!(!encoded.contains("secret"));
        assert_eq!(snap["events"][0]["call_id"], "redacted");
    }
}
