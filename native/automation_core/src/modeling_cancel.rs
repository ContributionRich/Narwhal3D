//! OURS: Explicit typed cancellation for the calling MCP session's pending modeling review.
//!
//! Cancelling before `consume` prevents publication and spends the ticket with a
//! canonical `modeling_cancelled` result. Cancelling after `consume` or after
//! completion reports `too_late` with `action: "poll_result"` without claiming
//! rollback or physical kernel interruption.

use crate::provider::ToolResult;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const MCP_TOOL_NAME: &str = "narwhal.model_cancel";
pub const MAX_REQUEST_ID_LEN: usize = 96;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CancelOutcome {
    /// Pending review (Awaiting or Approved before consume) was transitioned to Finished/cancelled.
    Cancelled {
        request_id: String,
        already_cancelled: bool,
    },
    /// Batch was already consumed for publication; host may be executing or publishing.
    TooLateConsumed { request_id: String },
    /// Batch already finished with a non-cancelled canonical outcome (published, rejected, failed, expired, stale).
    TooLateFinished {
        request_id: String,
        applied: Option<bool>,
        result_code: Option<String>,
    },
}

impl CancelOutcome {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Cancelled {
                request_id,
                already_cancelled,
            } => json!({
                "status": "cancelled",
                "code": "modeling_cancelled",
                "request_id": request_id,
                "cancelled": true,
                "already_cancelled": already_cancelled,
                "applied": false,
                "poll_tool": "narwhal.model_result",
                "physical_interruption": false,
                "rollback_claimed": false,
            }),
            Self::TooLateConsumed { request_id } => json!({
                "status": "too_late",
                "code": "modeling_already_consumed",
                "request_id": request_id,
                "cancelled": false,
                "applied": Value::Null,
                "action": "poll_result",
                "poll_tool": "narwhal.model_result",
                "physical_interruption": false,
                "rollback_claimed": false,
                "guidance": "Modeling batch was already consumed for publication. Poll narwhal.model_result for the canonical host outcome; cancellation does not interrupt kernel execution or roll back applied changes.",
            }),
            Self::TooLateFinished {
                request_id,
                applied,
                result_code,
            } => json!({
                "status": "too_late",
                "code": "modeling_already_finished",
                "request_id": request_id,
                "cancelled": false,
                "applied": applied,
                "result_code": result_code,
                "action": "poll_result",
                "poll_tool": "narwhal.model_result",
                "physical_interruption": false,
                "rollback_claimed": false,
                "guidance": "Modeling request already finished. Poll narwhal.model_result for the canonical host outcome.",
            }),
        }
    }
}

pub fn validate_request_id(request_id: &str) -> Result<(), &'static str> {
    if request_id.is_empty()
        || request_id.len() > MAX_REQUEST_ID_LEN
        || !request_id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    {
        return Err("invalid_modeling_request_id");
    }
    Ok(())
}

pub fn mcp_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "request_id": {
                "type": "string",
                "minLength": 1,
                "maxLength": MAX_REQUEST_ID_LEN
            }
        },
        "required": ["request_id"],
        "additionalProperties": false
    })
}

pub fn validate_mcp(args: &Map<String, Value>) -> Result<(), &'static str> {
    if args.len() != 1 {
        return Err("invalid_arguments");
    }
    let id = args
        .get("request_id")
        .and_then(Value::as_str)
        .ok_or("invalid_arguments")?;
    validate_request_id(id).map_err(|_| "invalid_arguments")
}

pub fn cancelled_tool_result(request_id: &str) -> ToolResult {
    ToolResult {
        call_id: request_id.to_owned(),
        is_error: true,
        output: json!({
            "code": "modeling_cancelled",
            "applied": false,
            "cancelled": true,
            "guidance": "Pending modeling review was cancelled before publication. Start a new request_id to submit another batch.",
        }),
    }
}

pub fn is_cancelled_result(result: Option<&ToolResult>) -> bool {
    result.is_some_and(|r| r.is_error && r.output["code"] == "modeling_cancelled")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_id_and_mcp_validation_are_strict() {
        assert_eq!(validate_request_id("req_01-aZ"), Ok(()));
        assert_eq!(validate_request_id(""), Err("invalid_modeling_request_id"));
        assert_eq!(validate_request_id(&"a".repeat(MAX_REQUEST_ID_LEN)), Ok(()));
        assert_eq!(
            validate_request_id(&"a".repeat(MAX_REQUEST_ID_LEN + 1)),
            Err("invalid_modeling_request_id")
        );
        for bad in ["req/1", "req 1", "req.1", "../x", "req\0"] {
            assert_eq!(validate_request_id(bad), Err("invalid_modeling_request_id"));
        }

        let ok_args: Map<String, Value> =
            serde_json::from_value(json!({"request_id": "req-1"})).unwrap();
        assert_eq!(validate_mcp(&ok_args), Ok(()));

        for bad_json in [
            json!({}),
            json!({"request_id": ""}),
            json!({"request_id": 42}),
            json!({"request_id": "req-1", "force": true}),
            json!({"request_id": "bad space"}),
        ] {
            let map: Map<String, Value> = serde_json::from_value(bad_json).unwrap();
            assert_eq!(validate_mcp(&map), Err("invalid_arguments"));
        }
    }
}
