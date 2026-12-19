// SPDX-License-Identifier: GPL-3.0-or-later
//! Local-consent file action authority for Save, Save As, Open, and Import.
//!
//! Agents can NEVER supply paths, filenames, directories, URLs, or URIs.
//! Every invocation requires fresh per-call local consent (confirmation or
//! local file-picker choice), even when chat Build mode is enabled.
//! `narwhal_save` refuses untitled documents by name (`untitled_document`).
//! `narwhal_open` enforces the application's unsaved-changes prompt whenever the
//! active document has unsaved modifications and never discards edits silently.

use crate::conversation::Token;
use crate::provider::ToolResult;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

const MAX_ATTEMPTS: usize = 64;
const MAX_FILE_BYTES: u64 = 1_073_741_824;
const MAX_OBJECT_COUNT: u64 = 100_000;

/// Argument keys that must always be rejected by name so agents cannot supply
/// filesystem paths, file names, directories, or network/file URIs.
pub const FORBIDDEN_PATH_KEYS: &[&str] = &[
    "path",
    "filepath",
    "file_path",
    "file",
    "filename",
    "file_name",
    "dir",
    "directory",
    "folder",
    "url",
    "uri",
    "destination",
    "target",
    "source",
];

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FileActionKind {
    Save,
    SaveAs,
    Open,
    Import,
}

impl FileActionKind {
    pub const fn tool_name(self) -> &'static str {
        match self {
            Self::Save => "narwhal_save",
            Self::SaveAs => "narwhal_save_as",
            Self::Open => "narwhal_open",
            Self::Import => "narwhal_import",
        }
    }

    pub const fn mcp_tool_name(self) -> &'static str {
        match self {
            Self::Save => "narwhal.save",
            Self::SaveAs => "narwhal.save_as",
            Self::Open => "narwhal.open",
            Self::Import => "narwhal.import",
        }
    }

    pub fn from_tool_name(name: &str) -> Option<Self> {
        match name {
            "narwhal_save" => Some(Self::Save),
            "narwhal_save_as" => Some(Self::SaveAs),
            "narwhal_open" => Some(Self::Open),
            "narwhal_import" => Some(Self::Import),
            _ => None,
        }
    }

    pub fn from_mcp_name(name: &str) -> Option<Self> {
        match name {
            "narwhal.save" => Some(Self::Save),
            "narwhal.save_as" => Some(Self::SaveAs),
            "narwhal.open" => Some(Self::Open),
            "narwhal.import" => Some(Self::Import),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Completed,
    Canceled,
    UntitledDocument,
    UnsavedChangesRefused,
    Unavailable,
    StaleContext,
    Failed,
}

impl Outcome {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Canceled => "canceled",
            Self::UntitledDocument => "untitled_document",
            Self::UnsavedChangesRefused => "unsaved_changes_refused",
            Self::Unavailable => "unavailable",
            Self::StaleContext => "stale_context",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocumentState {
    pub has_path: bool,
    pub has_unsaved_changes: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GateState {
    AwaitingLocalConsent,
    Consented,
    Finished,
}

/// Strict parameter schema for in-app file-action tools (`narwhal_save`,
/// `narwhal_save_as`, `narwhal_open`, `narwhal_import`). Accepts zero fields;
/// any path, file, directory, URL, or URI key is refused by schema.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {},
        "required": [],
        "additionalProperties": false
    })
}

/// Strict MCP parameter schema for `narwhal.save`, `narwhal.save_as`,
/// `narwhal.open`, `narwhal.import`, and `narwhal.file_action_result`.
pub fn mcp_schema(_result_only: bool) -> Value {
    json!({
        "type": "object",
        "properties": {
            "request_id": {
                "type": "string",
                "minLength": 1,
                "maxLength": 96
            }
        },
        "required": ["request_id"],
        "additionalProperties": false
    })
}

fn check_forbidden_path_keys(args: &Map<String, Value>) -> Result<(), &'static str> {
    if args
        .keys()
        .any(|key| FORBIDDEN_PATH_KEYS.contains(&key.to_ascii_lowercase().as_str()))
    {
        return Err("path_arguments_not_allowed");
    }
    Ok(())
}

/// Validate in-app file-action tool arguments. Rejects any path-like keys by
/// name (`path_arguments_not_allowed`) and any non-empty argument object.
pub fn validate(args: &Map<String, Value>) -> Result<(), &'static str> {
    check_forbidden_path_keys(args)?;
    if !args.is_empty() {
        return Err("invalid_file_action_arguments");
    }
    Ok(())
}

/// Validate MCP file-action and `narwhal.file_action_result` arguments.
/// Rejects path-like keys by name and requires only a bounded `request_id`.
pub fn validate_mcp(args: &Map<String, Value>, _result_only: bool) -> Result<(), &'static str> {
    check_forbidden_path_keys(args)?;
    if args.len() != 1
        || !args
            .get("request_id")
            .and_then(Value::as_str)
            .is_some_and(crate::export_action::request_id_valid)
    {
        return Err("invalid_file_action_arguments");
    }
    Ok(())
}

fn normalize_result_counts(
    kind: FileActionKind,
    outcome: Outcome,
    file_bytes: u64,
    object_count: u64,
) -> Result<(u64, u64, bool), &'static str> {
    if outcome != Outcome::Completed {
        if file_bytes != 0 || object_count != 0 {
            return Err("invalid_file_action_result");
        }
        return Ok((0, 0, false));
    }
    match kind {
        FileActionKind::Save | FileActionKind::SaveAs => {
            if file_bytes == 0 || object_count != 0 {
                return Err("invalid_file_action_result");
            }
            let capped = file_bytes > MAX_FILE_BYTES;
            Ok((file_bytes.min(MAX_FILE_BYTES), 0, capped))
        }
        FileActionKind::Open | FileActionKind::Import => {
            if file_bytes != 0 {
                return Err("invalid_file_action_result");
            }
            let capped = object_count > MAX_OBJECT_COUNT;
            Ok((0, object_count.min(MAX_OBJECT_COUNT), capped))
        }
    }
}

fn build_result(
    call_id: &str,
    kind: FileActionKind,
    outcome: Outcome,
    file_bytes: u64,
    object_count: u64,
) -> Result<ToolResult, &'static str> {
    let (reported_bytes, reported_objects, count_capped) =
        normalize_result_counts(kind, outcome, file_bytes, object_count)?;
    let completed = outcome == Outcome::Completed;
    let mut output = json!({
        "kind": "local_file_action",
        "action": kind,
        "completed": completed,
        "outcome": outcome,
        "code": outcome.code(),
        "file_bytes": reported_bytes,
        "object_count": reported_objects,
        "path_disclosed": false,
        "document_replaced": completed && kind == FileActionKind::Open,
        "document_mutated": completed && kind == FileActionKind::Import,
    });
    if count_capped {
        output["count_capped"] = json!(true);
    }
    Ok(ToolResult {
        call_id: call_id.to_owned(),
        is_error: !completed,
        output,
    })
}

fn provider_call_id_valid(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && !id.chars().any(|c| c.is_whitespace() || c.is_control())
}

struct Attempt {
    session: Token,
    kind: FileActionKind,
    context: crate::modeling::Context,
    doc_state: DocumentState,
    unsaved_settled: bool,
    state: GateState,
    local_consent_granted: bool,
    result: Option<ToolResult>,
}

/// Per-call local consent gate for in-app file actions (`narwhal_save`,
/// `narwhal_save_as`, `narwhal_open`, `narwhal_import`).
#[derive(Default)]
pub struct Gate {
    attempts: BTreeMap<String, Attempt>,
    timeline_events: Vec<crate::receipt_timeline::FileActionTransition>,
}

impl Gate {
    pub fn clear(&mut self) {
        self.attempts.clear();
        self.timeline_events.clear();
    }

    pub fn stage(
        &mut self,
        session: Token,
        call_id: String,
        kind: FileActionKind,
        context: crate::modeling::Context,
        doc_state: DocumentState,
    ) -> Result<Value, &'static str> {
        context.validate()?;
        if !provider_call_id_valid(&call_id)
            || self.attempts.contains_key(&call_id)
            || self.attempts.len() >= MAX_ATTEMPTS
        {
            return Err("file_action_already_consumed");
        }
        if kind == FileActionKind::Save && !doc_state.has_path {
            let result = build_result(&call_id, kind, Outcome::UntitledDocument, 0, 0)?;
            self.attempts.insert(
                call_id.clone(),
                Attempt {
                    session,
                    kind,
                    context,
                    doc_state,
                    unsaved_settled: true,
                    state: GateState::Finished,
                    local_consent_granted: false,
                    result: Some(result.clone()),
                },
            );
            self.timeline_events
                .push(crate::receipt_timeline::FileActionTransition {
                    call_id,
                    kind,
                    outcome: Outcome::UntitledDocument,
                    file_bytes: 0,
                    object_count: 0,
                });
            return Ok(json!({
                "status": "refused",
                "action": kind,
                "code": Outcome::UntitledDocument.code(),
                "outcome": Outcome::UntitledDocument,
                "completed": false,
                "result": result,
            }));
        }
        let unsaved_settled = kind != FileActionKind::Open || !doc_state.has_unsaved_changes;
        self.attempts.insert(
            call_id,
            Attempt {
                session,
                kind,
                context,
                doc_state,
                unsaved_settled,
                state: GateState::AwaitingLocalConsent,
                local_consent_granted: false,
                result: None,
            },
        );
        Ok(json!({
            "status": "awaiting_local_consent",
            "action": kind,
            "completed": false,
            "requires_local_confirmation": kind == FileActionKind::Save,
            "requires_local_picker": kind != FileActionKind::Save,
            "requires_unsaved_prompt": kind == FileActionKind::Open && doc_state.has_unsaved_changes,
        }))
    }

    pub fn check_fresh(
        &mut self,
        session: &Token,
        call_id: &str,
        current: &crate::modeling::Context,
    ) -> Result<Value, &'static str> {
        current.validate()?;
        let attempt = self.attempts.get(call_id).ok_or("file_action_not_staged")?;
        if &attempt.session != session || attempt.state != GateState::AwaitingLocalConsent {
            return Err("file_action_result_stale");
        }
        if &attempt.context != current {
            return self.record_terminal(call_id, Outcome::StaleContext, 0, 0);
        }
        Ok(json!({ "status": "fresh", "action": attempt.kind }))
    }

    pub fn settle_unsaved(
        &mut self,
        session: &Token,
        call_id: &str,
        before: &crate::modeling::Context,
        current: &crate::modeling::Context,
        proceed: bool,
        outcome_if_stopped: Option<Outcome>,
    ) -> Result<Value, &'static str> {
        before.validate()?;
        current.validate()?;
        let attempt = self
            .attempts
            .get_mut(call_id)
            .ok_or("file_action_not_staged")?;
        if &attempt.session != session || attempt.state != GateState::AwaitingLocalConsent {
            return Err("file_action_result_stale");
        }
        if attempt.kind != FileActionKind::Open {
            return Err("invalid_file_action_state");
        }
        if &attempt.context != before
            || current.document_session != attempt.context.document_session
        {
            return self.record_terminal(call_id, Outcome::StaleContext, 0, 0);
        }
        if !proceed {
            let stop_outcome = match outcome_if_stopped {
                Some(Outcome::Canceled) => Outcome::Canceled,
                Some(Outcome::UnsavedChangesRefused) => Outcome::UnsavedChangesRefused,
                Some(Outcome::Unavailable) => Outcome::Unavailable,
                Some(Outcome::StaleContext) => Outcome::StaleContext,
                _ => Outcome::Failed,
            };
            return self.record_terminal(call_id, stop_outcome, 0, 0);
        }
        attempt.unsaved_settled = true;
        // Saving the dirty document inside the unsaved-changes prompt legitimately
        // updates document fingerprint/undo_top_serial within the same session.
        attempt.context = current.clone();
        Ok(json!({
            "status": "unsaved_settled",
            "action": attempt.kind,
        }))
    }

    pub fn decide_consent(
        &mut self,
        session: &Token,
        call_id: &str,
        current: &crate::modeling::Context,
        allow: bool,
    ) -> Result<Value, &'static str> {
        current.validate()?;
        let attempt = self
            .attempts
            .get_mut(call_id)
            .ok_or("file_action_not_staged")?;
        if &attempt.session != session || attempt.state != GateState::AwaitingLocalConsent {
            return Err("file_action_result_stale");
        }
        if &attempt.context != current {
            return self.record_terminal(call_id, Outcome::StaleContext, 0, 0);
        }
        if !allow {
            return self.record_terminal(call_id, Outcome::Canceled, 0, 0);
        }
        if attempt.kind == FileActionKind::Open
            && attempt.doc_state.has_unsaved_changes
            && !attempt.unsaved_settled
        {
            return Err("unsaved_changes_prompt_required");
        }
        attempt.state = GateState::Consented;
        attempt.local_consent_granted = true;
        Ok(json!({
            "status": "consented",
            "action": attempt.kind,
        }))
    }

    pub fn finish(
        &mut self,
        session: &Token,
        call_id: &str,
        outcome: Outcome,
        file_bytes: u64,
        object_count: u64,
        current: &crate::modeling::Context,
    ) -> Result<ToolResult, &'static str> {
        current.validate()?;
        let attempt = self
            .attempts
            .get_mut(call_id)
            .ok_or("file_action_not_staged")?;
        if &attempt.session != session || attempt.result.is_some() {
            return Err("file_action_result_stale");
        }
        if outcome == Outcome::Completed {
            if attempt.state != GateState::Consented || !attempt.local_consent_granted {
                return Err("file_action_consent_required");
            }
            if attempt.kind == FileActionKind::Open
                && attempt.doc_state.has_unsaved_changes
                && !attempt.unsaved_settled
            {
                return Err("unsaved_changes_prompt_required");
            }
            // `decide_consent` already verified the full pre-write context. During
            // `save_model`, object-table order normalization may alter the encoded
            // document digest without changing document identity.
            if matches!(attempt.kind, FileActionKind::Save | FileActionKind::SaveAs)
                && current.document_session != attempt.context.document_session
            {
                let result = build_result(call_id, attempt.kind, Outcome::StaleContext, 0, 0)?;
                attempt.state = GateState::Finished;
                attempt.result = Some(result.clone());
                self.timeline_events
                    .push(crate::receipt_timeline::FileActionTransition {
                        call_id: call_id.to_owned(),
                        kind: attempt.kind,
                        outcome: Outcome::StaleContext,
                        file_bytes: 0,
                        object_count: 0,
                    });
                return Ok(result);
            }
        }
        let result = build_result(call_id, attempt.kind, outcome, file_bytes, object_count)?;
        let kind = attempt.kind;
        attempt.state = GateState::Finished;
        attempt.result = Some(result.clone());
        self.timeline_events
            .push(crate::receipt_timeline::FileActionTransition {
                call_id: call_id.to_owned(),
                kind,
                outcome,
                file_bytes,
                object_count,
            });
        Ok(result)
    }

    fn record_terminal(
        &mut self,
        call_id: &str,
        outcome: Outcome,
        file_bytes: u64,
        object_count: u64,
    ) -> Result<Value, &'static str> {
        let attempt = self
            .attempts
            .get_mut(call_id)
            .ok_or("file_action_not_staged")?;
        if attempt.result.is_some() {
            return Err("file_action_result_stale");
        }
        let result = build_result(call_id, attempt.kind, outcome, file_bytes, object_count)?;
        let kind = attempt.kind;
        attempt.state = GateState::Finished;
        attempt.result = Some(result.clone());
        self.timeline_events
            .push(crate::receipt_timeline::FileActionTransition {
                call_id: call_id.to_owned(),
                kind,
                outcome,
                file_bytes,
                object_count,
            });
        Ok(json!({
            "status": if outcome == Outcome::Canceled { "canceled" } else { "finished" },
            "result": result,
        }))
    }

    pub fn verify(&self, session: &Token, result: &ToolResult) -> Result<(), &'static str> {
        let attempt = self
            .attempts
            .get(&result.call_id)
            .ok_or("file_action_not_staged")?;
        if &attempt.session != session
            || attempt.result.as_ref().is_none_or(|expected| {
                expected.call_id != result.call_id
                    || expected.is_error != result.is_error
                    || expected.output != result.output
            })
        {
            return Err("file_action_result_not_canonical");
        }
        Ok(())
    }

    pub(crate) fn has_in_flight(&self) -> bool {
        self.attempts.values().any(|a| a.result.is_none())
    }

    pub(crate) fn in_flight_call_ids(&self) -> Vec<String> {
        self.attempts
            .iter()
            .filter(|(_, a)| a.result.is_none())
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub(crate) fn drain_timeline_events(
        &mut self,
    ) -> Vec<crate::receipt_timeline::FileActionTransition> {
        std::mem::take(&mut self.timeline_events)
    }

    pub(crate) fn capsule_file_actions(
        &self,
    ) -> (
        Vec<crate::resume_capsule::ReceiptProvenance>,
        Vec<crate::resume_capsule::UnresolvedItem>,
    ) {
        let mut receipts = Vec::new();
        let mut unresolved = Vec::new();
        for (call_id, attempt) in &self.attempts {
            if let Some(result) = &attempt.result {
                receipts.push(crate::resume_capsule::ReceiptProvenance {
                    call_id: call_id.clone(),
                    tool: attempt.kind.tool_name().into(),
                    source: crate::resume_capsule::ReceiptSource::LocalFileAction,
                    applied: matches!(attempt.kind, FileActionKind::Open | FileActionKind::Import)
                        && !result.is_error,
                    undo_performed: false,
                    undo_serial: None,
                    object_ids: Vec::new(),
                    confirmed: !result.is_error && result.output["completed"] == true,
                });
            } else {
                let summary = if attempt.state == GateState::Consented {
                    "Local file action was consented but its completion receipt was not recorded; inspect the document and destination before any new action."
                } else {
                    "Local file action was awaiting local consent and was not completed; confirm or pick a file freshly after resume."
                };
                unresolved.push(crate::resume_capsule::UnresolvedItem {
                    kind: crate::resume_capsule::UnresolvedKind::PendingFileAction,
                    summary: summary.into(),
                    related_call_id: Some(call_id.clone()),
                });
            }
        }
        (receipts, unresolved)
    }
}

/// Bounded per-call local consent state machine for external MCP file actions
/// (`narwhal.save`, `narwhal.save_as`, `narwhal.open`, `narwhal.import`) and
/// redacted result polling (`narwhal.file_action_result`).
#[derive(Default)]
pub struct ExternalGate {
    receipts: Gate,
}

impl ExternalGate {
    pub fn clear(&mut self) {
        self.receipts.clear();
    }

    pub(crate) fn has_in_flight(&self) -> bool {
        self.receipts.has_in_flight()
    }

    pub(crate) fn in_flight_call_ids(&self) -> Vec<String> {
        self.receipts.in_flight_call_ids()
    }

    pub(crate) fn drain_timeline_events(
        &mut self,
    ) -> Vec<crate::receipt_timeline::FileActionTransition> {
        self.receipts.drain_timeline_events()
    }

    pub(crate) fn capsule_file_actions(
        &self,
    ) -> (
        Vec<crate::resume_capsule::ReceiptProvenance>,
        Vec<crate::resume_capsule::UnresolvedItem>,
    ) {
        self.receipts.capsule_file_actions()
    }

    pub fn stage(
        &mut self,
        session: Token,
        id: String,
        kind: FileActionKind,
        context: crate::modeling::Context,
        doc_state: DocumentState,
    ) -> Result<Value, &'static str> {
        if !crate::export_action::request_id_valid(&id)
            || self.receipts.attempts.len() >= MAX_ATTEMPTS
            || self.receipts.attempts.contains_key(&id)
        {
            return Err("file_action_replayed_or_budget");
        }
        let mut staged = self
            .receipts
            .stage(session, id.clone(), kind, context, doc_state)?;
        if let Some(obj) = staged.as_object_mut() {
            obj.insert("request_id".into(), json!(id));
            obj.insert("poll_tool".into(), json!("narwhal.file_action_result"));
        }
        Ok(staged)
    }

    pub fn check_fresh(
        &mut self,
        session: &Token,
        id: &str,
        current: &crate::modeling::Context,
    ) -> Result<Value, &'static str> {
        self.receipts.check_fresh(session, id, current)
    }

    pub fn settle_unsaved(
        &mut self,
        session: &Token,
        id: &str,
        before: &crate::modeling::Context,
        current: &crate::modeling::Context,
        proceed: bool,
        outcome_if_stopped: Option<Outcome>,
    ) -> Result<Value, &'static str> {
        self.receipts
            .settle_unsaved(session, id, before, current, proceed, outcome_if_stopped)
    }

    pub fn decide_consent(
        &mut self,
        session: &Token,
        id: &str,
        current: &crate::modeling::Context,
        allow: bool,
    ) -> Result<Value, &'static str> {
        self.receipts.decide_consent(session, id, current, allow)
    }

    pub fn finish(
        &mut self,
        session: &Token,
        id: &str,
        outcome: Outcome,
        file_bytes: u64,
        object_count: u64,
        current: &crate::modeling::Context,
    ) -> Result<Value, &'static str> {
        let result =
            self.receipts
                .finish(session, id, outcome, file_bytes, object_count, current)?;
        Ok(json!({ "result": result }))
    }

    pub fn abort(&mut self, session: &Token, id: &str) -> Result<Value, &'static str> {
        let attempt = self
            .receipts
            .attempts
            .get(id)
            .ok_or("file_action_not_found")?;
        if &attempt.session != session {
            return Err("file_action_context_stale");
        }
        self.receipts.record_terminal(id, Outcome::Failed, 0, 0)
    }

    pub fn lookup(&self, session: &Token, id: &str) -> Result<Value, &'static str> {
        let attempt = self
            .receipts
            .attempts
            .get(id)
            .ok_or("file_action_not_found")?;
        if &attempt.session != session {
            return Err("file_action_context_stale");
        }
        if let Some(result) = &attempt.result {
            Ok(json!({
                "status": "finished",
                "request_id": id,
                "result": result,
            }))
        } else {
            Ok(json!({
                "status": if attempt.state == GateState::Consented {
                    "running"
                } else {
                    "awaiting_local_consent"
                },
                "request_id": id,
                "action": attempt.kind,
                "completed": false,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(serial: u64) -> crate::modeling::Context {
        crate::modeling::Context {
            document_session: "doc".into(),
            fingerprint: "a".repeat(64),
            units: "Millimeters".into(),
            tolerance: 0.001,
            command_idle: true,
            undo_ready: true,
            layer_available: true,
            undo_top_serial: serial,
        }
    }

    fn session() -> Token {
        Token {
            conversation: 1,
            generation: 1,
            request: 1,
        }
    }

    #[test]
    fn path_and_uri_keys_are_rejected_by_name() {
        assert!(validate(&Map::new()).is_ok());
        assert!(validate_mcp(json!({"request_id": "req_1"}).as_object().unwrap(), false).is_ok());
        for key in [
            "path",
            "filepath",
            "file_path",
            "file",
            "filename",
            "file_name",
            "dir",
            "directory",
            "folder",
            "url",
            "uri",
            "Path",
            "URI",
        ] {
            let mut args = Map::new();
            args.insert(key.into(), json!("/tmp/model.narwhal"));
            assert_eq!(validate(&args), Err("path_arguments_not_allowed"), "{key}");
            args.insert("request_id".into(), json!("req_1"));
            assert_eq!(
                validate_mcp(&args, false),
                Err("path_arguments_not_allowed"),
                "{key}"
            );
        }
        assert_eq!(
            validate(json!({"extra": true}).as_object().unwrap()),
            Err("invalid_file_action_arguments")
        );
        assert_eq!(
            validate_mcp(json!({"request_id": "../bad"}).as_object().unwrap(), false),
            Err("invalid_file_action_arguments")
        );
    }

    #[test]
    fn save_refuses_untitled_document_and_requires_local_confirmation() {
        let mut gate = Gate::default();
        let untitled = gate
            .stage(
                session(),
                "save_untitled".into(),
                FileActionKind::Save,
                context(0),
                DocumentState {
                    has_path: false,
                    has_unsaved_changes: true,
                },
            )
            .unwrap();
        assert_eq!(untitled["status"], "refused");
        assert_eq!(untitled["code"], "untitled_document");
        assert_eq!(untitled["result"]["is_error"], true);
        assert_eq!(untitled["result"]["output"]["outcome"], "untitled_document");
        assert_eq!(untitled["result"]["output"]["path_disclosed"], false);

        let staged = gate
            .stage(
                session(),
                "save_named".into(),
                FileActionKind::Save,
                context(1),
                DocumentState {
                    has_path: true,
                    has_unsaved_changes: true,
                },
            )
            .unwrap();
        assert_eq!(staged["status"], "awaiting_local_consent");
        assert_eq!(staged["requires_local_confirmation"], true);

        // Skipping local confirmation MUST fail closed.
        assert_eq!(
            gate.finish(
                &session(),
                "save_named",
                Outcome::Completed,
                512,
                0,
                &context(1)
            )
            .unwrap_err(),
            "file_action_consent_required"
        );

        let consented = gate
            .decide_consent(&session(), "save_named", &context(1), true)
            .unwrap();
        assert_eq!(consented["status"], "consented");
        let done = gate
            .finish(
                &session(),
                "save_named",
                Outcome::Completed,
                512,
                0,
                &context(1),
            )
            .unwrap();
        assert!(!done.is_error);
        assert_eq!(done.output["outcome"], "completed");
        assert_eq!(done.output["completed"], true);
        assert_eq!(done.output["file_bytes"], 512);
        assert_eq!(done.output["path_disclosed"], false);
        gate.verify(&session(), &done).unwrap();
    }

    #[test]
    fn open_requires_unsaved_changes_settlement_before_consent_and_cancel_applies_nothing() {
        let mut gate = ExternalGate::default();
        let staged = gate
            .stage(
                session(),
                "open_dirty".into(),
                FileActionKind::Open,
                context(2),
                DocumentState {
                    has_path: true,
                    has_unsaved_changes: true,
                },
            )
            .unwrap();
        assert_eq!(staged["status"], "awaiting_local_consent");
        assert_eq!(staged["requires_unsaved_prompt"], true);

        // Consent without settling unsaved changes is refused by name.
        assert_eq!(
            gate.decide_consent(&session(), "open_dirty", &context(2), true)
                .unwrap_err(),
            "unsaved_changes_prompt_required"
        );
        assert_eq!(
            gate.finish(
                &session(),
                "open_dirty",
                Outcome::Completed,
                0,
                3,
                &context(2),
            )
            .unwrap_err(),
            "file_action_consent_required"
        );

        // Saving inside unsaved-changes prompt updates context within same session.
        let mut after_save = context(2);
        after_save.fingerprint = "b".repeat(64);
        assert_eq!(
            gate.settle_unsaved(
                &session(),
                "open_dirty",
                &context(2),
                &after_save,
                true,
                None
            )
            .unwrap()["status"],
            "unsaved_settled"
        );

        // Canceling at local file picker reports canceled and blocks completion.
        let canceled = gate
            .decide_consent(&session(), "open_dirty", &after_save, false)
            .unwrap();
        assert_eq!(canceled["status"], "canceled");
        assert_eq!(canceled["result"]["is_error"], true);
        assert_eq!(canceled["result"]["output"]["outcome"], "canceled");
        assert_eq!(canceled["result"]["output"]["completed"], false);
        assert_eq!(canceled["result"]["output"]["document_replaced"], false);
        assert!(
            gate.finish(
                &session(),
                "open_dirty",
                Outcome::Completed,
                0,
                3,
                &after_save,
            )
            .is_err()
        );
        let polled = gate.lookup(&session(), "open_dirty").unwrap();
        assert_eq!(polled["status"], "finished");
        assert_eq!(polled["result"]["output"]["outcome"], "canceled");
    }
}
