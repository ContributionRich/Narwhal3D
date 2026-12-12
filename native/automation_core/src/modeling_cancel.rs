//! OURS: typed MCP cancellation of a still-pending modeling review.
//!
//! Scope is deliberately narrow: this module owns only the
//! `narwhal.model_cancel` argument shape and the truthful outcome objects for
//! that call. Whether a ticket may still be cancelled is decided by
//! `modeling::Gate::cancel_pending` from the record state; this module never
//! touches document geometry, Undo, or publication. Cancelling is only
//! possible before the ticket is consumed. After consumption the honest
//! answer is `too_late` with a pointer to poll `narwhal.model_result` --
//! never a claim of rollback or of interrupting a running kernel operation.

use serde_json::{Map, Value, json};

/// MCP tool name for cancelling a pending modeled batch by its request id.
pub const TOOL: &str = "narwhal.model_cancel";
/// MCP tool that reports the canonical outcome once a ticket is finished.
pub const RESULT_TOOL: &str = "narwhal.model_result";

/// The only outcomes `narwhal.model_cancel` can honestly report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The ticket was awaiting review (or approved but not yet consumed) and
    /// is now terminally cancelled; it can never be consumed or published.
    Cancelled,
    /// A repeat cancel of an already-cancelled ticket. Idempotent: the same
    /// terminal outcome, no new ticket, no refreshed deadline.
    AlreadyCancelled,
    /// The ticket was already consumed (or finished). Cancellation arrived
    /// too late; the caller must poll `narwhal.model_result` for the
    /// canonical outcome instead of treating this as a cancellation.
    TooLate,
}

/// A modeling request id is a bounded ASCII identifier, matching the shape
/// `narwhal.model` accepts for `request_id` (at most 96 bytes of
/// alphanumerics, underscore or hyphen).
pub fn request_id_valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

/// Strict MCP argument validation for `narwhal.model_cancel`: exactly one
/// field, `request_id`, with the same shape as the original staged request.
/// Unknown fields (including authority claims such as a mode) are refused.
pub fn validate_mcp(args: &Map<String, Value>) -> Result<(), &'static str> {
    if args.len() != 1 {
        return Err("invalid_arguments");
    }
    let id = args
        .get("request_id")
        .and_then(Value::as_str)
        .ok_or("invalid_arguments")?;
    if !request_id_valid(id) {
        return Err("invalid_arguments");
    }
    Ok(())
}

/// MCP schema for `narwhal.model_cancel`.
pub fn mcp_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "request_id": {"type": "string", "maxLength": 96}
        },
        "required": ["request_id"],
        "additionalProperties": false,
    })
}

/// Build the truthful outcome object for a cancel call.
///
/// - `Cancelled` / `AlreadyCancelled`: `status` is `modeling_cancelled`,
///   `code` is `modeling_cancelled`, `applied` is `false`, and
///   `already_cancelled` tells a first cancel from an idempotent repeat.
/// - `TooLate`: `status` and `code` say `too_late` /
///   `modeling_cancel_too_late`, `applied` is `null` (the outcome is owned
///   by the in-flight or finished publication, not by this call), and
///   `poll_tool` points at `narwhal.model_result`. It never claims the
///   batch was cancelled, rolled back, or interrupted.
pub fn outcome_value(kind: Outcome, request_id: &str) -> Value {
    match kind {
        Outcome::Cancelled | Outcome::AlreadyCancelled => json!({
            "status": "modeling_cancelled",
            "code": "modeling_cancelled",
            "request_id": request_id,
            "applied": false,
            "cancelled": true,
            "already_cancelled": kind == Outcome::AlreadyCancelled,
            "guidance": "This pending review will not be published. Submit a new batch with a new request_id if still wanted; never replay this ticket.",
        }),
        Outcome::TooLate => json!({
            "status": "too_late",
            "code": "modeling_cancel_too_late",
            "request_id": request_id,
            "applied": Value::Null,
            "cancelled": false,
            "poll_tool": RESULT_TOOL,
            "guidance": "Already consumed or finished; cancellation cannot roll back or interrupt it. Poll narwhal.model_result with the original request_id for the canonical outcome.",
        }),
    }
}

/// The canonical tool result recorded on a cancelled ticket, so that
/// `narwhal.model_result` polling reports the cancellation (an error with
/// `applied: false`) rather than a synthesized success.
pub fn cancelled_result(call_id: &str) -> crate::provider::ToolResult {
    crate::provider::ToolResult {
        call_id: call_id.into(),
        is_error: true,
        output: json!({
            "code": "modeling_cancelled",
            "applied": false,
            "cancelled": true,
            "guidance": "Cancelled before consumption; nothing was published. Submit a new batch with a new request_id if still wanted; never replay this ticket.",
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn strict_single_field_request_id() {
        assert!(validate_mcp(&args(json!({"request_id": "req-1"}))).is_ok());
        assert!(validate_mcp(&args(json!({"request_id": "a".repeat(96)}))).is_ok());
        for bad in [
            json!({}),
            json!({"request_id": ""}),
            json!({"request_id": "a".repeat(97)}),
            json!({"request_id": "has/slash"}),
            json!({"request_id": "has.dot"}),
            json!({"request_id": "has space"}),
            json!({"request_id": 7}),
            json!({"request_id": null}),
            json!({"request_id": "req-1", "mode": "build"}),
            json!({"request_id": "req-1", "force": true}),
        ] {
            assert_eq!(
                validate_mcp(&args(bad.clone())),
                Err("invalid_arguments"),
                "{bad}"
            );
        }
    }

    #[test]
    fn outcomes_never_claim_too_late_was_cancelled() {
        let cancelled = outcome_value(Outcome::Cancelled, "req-1");
        assert_eq!(cancelled["status"], "modeling_cancelled");
        assert_eq!(cancelled["applied"], false);
        assert_eq!(cancelled["already_cancelled"], false);
        let repeat = outcome_value(Outcome::AlreadyCancelled, "req-1");
        assert_eq!(repeat["status"], "modeling_cancelled");
        assert_eq!(repeat["already_cancelled"], true);
        let late = outcome_value(Outcome::TooLate, "req-1");
        assert_eq!(late["status"], "too_late");
        assert_eq!(late["code"], "modeling_cancel_too_late");
        assert_eq!(late["cancelled"], false);
        assert_eq!(late["poll_tool"], "narwhal.model_result");
        assert!(late["applied"].is_null());
        let result = cancelled_result("req-1");
        assert!(result.is_error);
        assert_eq!(result.output["code"], "modeling_cancelled");
        assert_eq!(result.output["applied"], false);
    }
}
