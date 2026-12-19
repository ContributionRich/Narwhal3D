//! OURS: bounded, typed validation and provider message construction for an inline
//! viewport JPEG artifact. This is bounded transport-shape validation only. It is
//! NOT image decoding, NOT JPEG parsing, and NOT geometry validation. The payload
//! is inline base64 (no external URLs or file paths are ever carried), and nothing
//! here asserts that the displayed geometry is valid (`geometry_validity_verified`
//! is always `false`).
//!
//! The exact output contract is a JSON object with these and only these fields:
//!   { "kind":"viewport_image", "mime_type":"image/jpeg", "data":<base64>,
//!     "width":<u32>, "height":<u32>, "scope":"active_viewport_only",
//!     "geometry_validity_verified":false }
//! Validation: width and height in 1..=320; data is strict base64 of length
//! 16..=12288, a multiple of 4, at most 2 trailing padding '=' (only at the end),
//! alphabet A-Z a-z 0-9 + /, and starts with the JPEG SOI marker "/9j/".
//!
//! No new dependencies: only serde_json (already a crate dependency) is used.
//! The parent owns native tool authorization/consent and UI capture, and appends
//! this image user message after all correlated tool results so tool correlation
//! is retained.

use crate::{
    conversation::Token,
    provider::{Provider, ToolResult},
};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

/// Local-snapshot provenance text carried with the image. Explicitly a display
/// image with no geometry-validity claim.
const PROVENANCE: &str = "Local snapshot of the active viewport (active_viewport_only). \
                          Display image only; it is not geometry and carries no \
                          geometry-validity claim (geometry_validity_verified=false).";

/// The exact allowed field set. Any other key, or a missing one, is rejected.
const FIELDS: [&str; 7] = [
    "kind",
    "mime_type",
    "data",
    "width",
    "height",
    "scope",
    "geometry_validity_verified",
];

/// Strict base64 shape check for a bounded inline JPEG payload.
fn jpeg_base64(data: &str) -> bool {
    let n = data.len();
    if !(16..=12288).contains(&n) || !n.is_multiple_of(4) || !data.starts_with("/9j/") {
        return false;
    }
    let pad = data.bytes().rev().take_while(|b| *b == b'=').count();
    if pad > 2 {
        return false;
    }
    data[..n - pad]
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

/// Strictly validate the exact viewport-image contract. Unknown or missing fields,
/// wrong types, wrong constants, or an out-of-bounds/invalid payload all yield the
/// single error `invalid_viewport_image`.
pub fn validate_output(output: &Value) -> Result<(), &'static str> {
    let obj = output.as_object().ok_or("invalid_viewport_image")?;
    if obj.len() != FIELDS.len() || !FIELDS.iter().copied().all(|f| obj.contains_key(f)) {
        return Err("invalid_viewport_image");
    }
    if obj["kind"].as_str() != Some("viewport_image") {
        return Err("invalid_viewport_image");
    }
    if obj["mime_type"].as_str() != Some("image/jpeg") {
        return Err("invalid_viewport_image");
    }
    if obj["scope"].as_str() != Some("active_viewport_only") {
        return Err("invalid_viewport_image");
    }
    if obj["geometry_validity_verified"].as_bool() != Some(false) {
        return Err("invalid_viewport_image");
    }
    let width = obj["width"].as_u64().ok_or("invalid_viewport_image")?;
    let height = obj["height"].as_u64().ok_or("invalid_viewport_image")?;
    if !(1..=320).contains(&width) || !(1..=320).contains(&height) {
        return Err("invalid_viewport_image");
    }
    let data = obj["data"].as_str().ok_or("invalid_viewport_image")?;
    if !jpeg_base64(data) {
        return Err("invalid_viewport_image");
    }
    Ok(())
}

/// A redacted, total summary: always strips the `data` payload, always marks the
/// artifact as visual-only, and never asserts geometry validity. Projects width,
/// height and mime_type only when they are valid.
pub fn summary(output: &Value) -> Value {
    let mut out = json!({
        "kind": "viewport_image",
        "scope": "active_viewport_only",
        "geometry_validity_verified": false,
        "visual_only": true,
    });
    if let Some(obj) = output.as_object() {
        if let Some(w) = obj
            .get("width")
            .and_then(Value::as_u64)
            .filter(|w| (1..=320).contains(w))
        {
            out["width"] = json!(w);
        }
        if let Some(h) = obj
            .get("height")
            .and_then(Value::as_u64)
            .filter(|h| (1..=320).contains(h))
        {
            out["height"] = json!(h);
        }
        if let Some(m) = obj.get("mime_type").and_then(Value::as_str)
            && !m.is_empty()
            && m.len() <= 128
        {
            out["mime_type"] = json!(m);
        }
    }
    out
}

/// Validate the contract and build the provider-specific user message that carries
/// the inline image plus the local-snapshot provenance text. Tool results remain the
/// normal correlated text; the parent appends this image message after them.
pub fn image_message(provider: Provider, output: &Value) -> Result<Value, &'static str> {
    validate_output(output)?;
    let data = output["data"].as_str().ok_or("invalid_viewport_image")?;
    let url = format!("data:image/jpeg;base64,{}", data);
    Ok(match provider {
        Provider::Openai | Provider::OpenaiCompatible => json!({
            "role": "user",
            "content": [
                {"type": "text", "text": PROVENANCE},
                {"type": "image_url", "image_url": {"url": url, "detail": "low"}},
            ],
        }),
        Provider::OpenaiResponses => json!({
            "role": "user",
            "content": [
                {"type": "input_text", "text": PROVENANCE},
                {"type": "input_image", "image_url": url, "detail": "low"},
            ],
        }),
        Provider::Anthropic => json!({
            "role": "user",
            "content": [
                {"type": "text", "text": PROVENANCE},
                {"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": data}},
            ],
        }),
    })
}

/// Strict MCP schema for `narwhal.capture_view` and `narwhal.capture_view_result`.
/// Only a bounded `request_id` is accepted; no paths, URLs, panes, regions or sizes.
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

/// Strictly validate MCP arguments for `narwhal.capture_view` and
/// `narwhal.capture_view_result`. Rejects unknown fields (including paths/URLs)
/// and malformed request IDs.
pub fn validate_mcp(args: &Map<String, Value>) -> Result<(), &'static str> {
    if args.len() != 1
        || !args
            .get("request_id")
            .and_then(Value::as_str)
            .is_some_and(crate::export_action::request_id_valid)
    {
        return Err("invalid_viewport_arguments");
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExternalState {
    Awaiting,
    Approved,
    Consumed,
    Finished,
}

struct ExternalAttempt {
    session: Token,
    context: crate::modeling::Context,
    deadline: Instant,
    state: ExternalState,
    result: Option<ToolResult>,
}

/// Bounded one-use local consent state machine for MCP viewport image sharing.
/// Bound to owner (client/session/generation) and document context; Build mode
/// is never read and never grants image consent.
#[derive(Default)]
pub struct ExternalGate {
    attempts: BTreeMap<String, ExternalAttempt>,
}

fn safe_abort_code(code: &str) -> &'static str {
    match code {
        "viewport_sharing_declined" => "viewport_sharing_declined",
        "viewport_image_budget" => "viewport_image_budget",
        "visual_context_stale" => "visual_context_stale",
        "visual_cancelled" => "visual_cancelled",
        "visual_expired" => "visual_expired",
        "invalid_viewport_image" => "invalid_viewport_image",
        _ => "viewport_capture_unavailable",
    }
}

impl ExternalGate {
    pub fn clear(&mut self) {
        self.attempts.clear();
    }

    pub(crate) fn live_permit_count(&self) -> usize {
        let now = Instant::now();
        self.attempts
            .values()
            .filter(|a| {
                matches!(a.state, ExternalState::Approved | ExternalState::Consumed)
                    && now <= a.deadline
            })
            .count()
    }

    pub fn stage(
        &mut self,
        session: Token,
        id: String,
        context: crate::modeling::Context,
    ) -> Result<Value, &'static str> {
        if !crate::export_action::request_id_valid(&id)
            || self.attempts.len() >= 64
            || self.attempts.contains_key(&id)
        {
            return Err("visual_replayed_or_budget");
        }
        context.validate()?;
        self.attempts.insert(
            id.clone(),
            ExternalAttempt {
                session,
                context,
                deadline: Instant::now() + Duration::from_secs(300),
                state: ExternalState::Awaiting,
                result: None,
            },
        );
        Ok(json!({
            "status": "awaiting_local_consent",
            "request_id": id,
            "shared": false,
            "poll_tool": "narwhal.capture_view_result",
        }))
    }

    fn checked(
        &mut self,
        session: &Token,
        id: &str,
        current: &crate::modeling::Context,
    ) -> Result<&mut ExternalAttempt, &'static str> {
        let attempt = self.attempts.get_mut(id).ok_or("visual_not_found")?;
        if &attempt.session != session {
            return Err("visual_context_stale");
        }
        if attempt.state == ExternalState::Finished {
            return Err("visual_decision_spent");
        }
        if Instant::now() > attempt.deadline {
            attempt.state = ExternalState::Finished;
            attempt.result = Some(ToolResult {
                call_id: id.into(),
                is_error: true,
                output: json!({
                    "code": "visual_expired",
                    "shared": false,
                    "retry_safe": false,
                }),
            });
            return Err("visual_expired");
        }
        if &attempt.context != current || current.validate().is_err() {
            attempt.state = ExternalState::Finished;
            attempt.result = Some(ToolResult {
                call_id: id.into(),
                is_error: true,
                output: json!({
                    "code": "visual_context_stale",
                    "shared": false,
                }),
            });
            return Err("visual_context_stale");
        }
        Ok(attempt)
    }

    pub fn decide(
        &mut self,
        session: &Token,
        id: &str,
        current: &crate::modeling::Context,
        allow: bool,
    ) -> Result<Value, &'static str> {
        let attempt = self.checked(session, id, current)?;
        if attempt.state != ExternalState::Awaiting {
            return Err("visual_decision_spent");
        }
        if allow {
            attempt.state = ExternalState::Approved;
            Ok(json!({
                "status": "visual_approved",
                "request_id": id,
                "allowed": true,
            }))
        } else {
            attempt.state = ExternalState::Finished;
            let result = ToolResult {
                call_id: id.into(),
                is_error: true,
                output: json!({
                    "code": "viewport_sharing_declined",
                    "shared": false,
                    "guidance": "Continue with geometric inspection only; do not ask again for this capture.",
                }),
            };
            attempt.result = Some(result.clone());
            Ok(json!({
                "status": "visual_declined",
                "request_id": id,
                "allowed": false,
                "result": result,
            }))
        }
    }

    pub fn consume(
        &mut self,
        session: &Token,
        id: &str,
        current: &crate::modeling::Context,
    ) -> Result<Value, &'static str> {
        let attempt = self.checked(session, id, current)?;
        if attempt.state != ExternalState::Approved {
            return Err("visual_approval_required");
        }
        attempt.state = ExternalState::Consumed;
        Ok(json!({
            "status": "visual_consumed",
            "request_id": id,
            "scope": "active_viewport_only",
            "max_dimension": 320,
            "max_base64_bytes": 12288,
        }))
    }

    pub fn finish(
        &mut self,
        session: &Token,
        id: &str,
        current: &crate::modeling::Context,
        output: Value,
    ) -> Result<Value, &'static str> {
        let attempt = self.attempts.get_mut(id).ok_or("visual_not_found")?;
        if &attempt.session != session {
            return Err("visual_context_stale");
        }
        if attempt.state != ExternalState::Consumed {
            return Err("visual_decision_spent");
        }
        if Instant::now() > attempt.deadline {
            attempt.state = ExternalState::Finished;
            attempt.result = Some(ToolResult {
                call_id: id.into(),
                is_error: true,
                output: json!({
                    "code": "visual_expired",
                    "shared": false,
                    "retry_safe": false,
                }),
            });
            return Err("visual_expired");
        }
        if &attempt.context != current || current.validate().is_err() {
            attempt.state = ExternalState::Finished;
            attempt.result = Some(ToolResult {
                call_id: id.into(),
                is_error: true,
                output: json!({
                    "code": "visual_context_stale",
                    "shared": false,
                }),
            });
            return Err("visual_context_stale");
        }
        if let Err(code) = validate_output(&output) {
            attempt.state = ExternalState::Finished;
            attempt.result = Some(ToolResult {
                call_id: id.into(),
                is_error: true,
                output: json!({
                    "code": code,
                    "shared": false,
                }),
            });
            return Err(code);
        }
        attempt.state = ExternalState::Finished;
        let result = ToolResult {
            call_id: id.into(),
            is_error: false,
            output,
        };
        attempt.result = Some(result.clone());
        Ok(json!({
            "status": "visual_recorded",
            "request_id": id,
            "result": result,
        }))
    }

    pub fn abort(&mut self, session: &Token, id: &str, code: &str) -> Result<Value, &'static str> {
        let attempt = self.attempts.get_mut(id).ok_or("visual_not_found")?;
        if &attempt.session != session {
            return Err("visual_context_stale");
        }
        if attempt.state == ExternalState::Finished {
            return Err("visual_decision_spent");
        }
        let code = safe_abort_code(code);
        attempt.state = ExternalState::Finished;
        let result = ToolResult {
            call_id: id.into(),
            is_error: true,
            output: json!({
                "code": code,
                "shared": false,
            }),
        };
        attempt.result = Some(result.clone());
        Ok(json!({
            "status": "visual_aborted",
            "request_id": id,
            "result": result,
        }))
    }

    fn expired_result(id: &str) -> ToolResult {
        ToolResult {
            call_id: id.into(),
            is_error: true,
            output: json!({
                "code": "visual_expired",
                "shared": false,
                "retry_safe": false,
            }),
        }
    }

    fn lookup_value(
        id: &str,
        attempt: &ExternalAttempt,
        expired: bool,
        distinguish_approved: bool,
    ) -> Value {
        if let Some(result) = &attempt.result {
            json!({
                "status": "finished",
                "request_id": id,
                "result": result,
            })
        } else if expired {
            json!({
                "status": "finished",
                "request_id": id,
                "result": Self::expired_result(id),
            })
        } else {
            let status = match attempt.state {
                ExternalState::Awaiting => "awaiting_local_consent",
                ExternalState::Approved if distinguish_approved => "approved",
                ExternalState::Approved | ExternalState::Consumed | ExternalState::Finished => {
                    "capturing"
                }
            };
            json!({
                "status": status,
                "request_id": id,
                "shared": false,
                "expires_in_seconds": attempt
                    .deadline
                    .saturating_duration_since(Instant::now())
                    .as_secs(),
            })
        }
    }

    pub(crate) fn peek_lookup(
        &self,
        request_token: &Token,
        id: &str,
    ) -> Result<Value, &'static str> {
        let attempt = self.attempts.get(id).ok_or("visual_not_found")?;
        if &attempt.session != request_token {
            return Err("visual_context_stale");
        }
        let expired = attempt.state != ExternalState::Finished && Instant::now() > attempt.deadline;
        Ok(Self::lookup_value(id, attempt, expired, true))
    }

    pub fn lookup(&mut self, session: &Token, id: &str) -> Result<Value, &'static str> {
        let attempt = self.attempts.get_mut(id).ok_or("visual_not_found")?;
        if &attempt.session != session {
            return Err("visual_context_stale");
        }
        if attempt.state != ExternalState::Finished && Instant::now() > attempt.deadline {
            attempt.state = ExternalState::Finished;
            attempt.result = Some(Self::expired_result(id));
        }
        Ok(Self::lookup_value(id, attempt, false, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Deterministic synthetic fixture: JPEG SOI marker "/9j/" followed by fixed
    // alphabet chars. 16 bytes, multiple of 4, no padding. Not a real image/evidence.
    const FIXTURE: &str = "/9j/QUJDREVGR0hJ";

    fn output(data: &str, width: u32, height: u32) -> Value {
        json!({
            "kind": "viewport_image",
            "mime_type": "image/jpeg",
            "data": data,
            "width": width,
            "height": height,
            "scope": "active_viewport_only",
            "geometry_validity_verified": false
        })
    }

    fn valid() -> Value {
        output(FIXTURE, 160, 120)
    }

    fn mutate(v: Value, key: &str, val: Value) -> Value {
        let mut v = v;
        v[key] = val;
        v
    }

    #[test]
    fn dimension_bounds_and_types() {
        assert_eq!(validate_output(&valid()), Ok(()));
        assert!(validate_output(&output(FIXTURE, 1, 1)).is_ok());
        assert!(validate_output(&output(FIXTURE, 320, 320)).is_ok());
        for bad in [0u32, 321, 4096] {
            assert_eq!(
                validate_output(&output(FIXTURE, bad, 160)),
                Err("invalid_viewport_image")
            );
            assert_eq!(
                validate_output(&output(FIXTURE, 160, bad)),
                Err("invalid_viewport_image")
            );
        }
        for val in [json!(1.5), json!("160"), Value::Null, json!(-1)] {
            assert_eq!(
                validate_output(&mutate(valid(), "width", val)),
                Err("invalid_viewport_image")
            );
        }
    }

    #[test]
    fn base64_alphabet_padding_and_prefix() {
        assert!(validate_output(&valid()).is_ok());
        for bad in [
            "QUB/QUJDREVGR0hJ",  // wrong prefix (no /9j/)
            "/9j/QU=JDREVGR0hJ", // '=' in the middle
            "/9j/QUJD-!EVGR0h",  // '-' and '!' not in alphabet
            "/9j/QUJDéEVGR0hJ",  // non-ascii
            "/9j/QUJDQUJDA===",  // 3 trailing padding
        ] {
            assert_eq!(
                validate_output(&output(bad, 160, 120)),
                Err("invalid_viewport_image"),
                "{bad}"
            );
        }
    }

    #[test]
    fn data_length_bounds() {
        assert!(validate_output(&output("/9j/QUJDQUJDQUJD", 160, 120)).is_ok()); // 16 ok
        let big = format!("/9j/{}", "QUJD".repeat(3073)); // 12296 > 12288
        assert_eq!(
            validate_output(&output(&big, 160, 120)),
            Err("invalid_viewport_image")
        );
        for bad in ["/9j/QUJDQUJD", "/9j/QUJDREVGR0hJQ"] {
            assert_eq!(
                validate_output(&output(bad, 160, 120)),
                Err("invalid_viewport_image"),
                "{bad}"
            );
        }
        let max = format!("/9j/{}", "QUJD".repeat(3071)); // 12288 ok
        assert!(validate_output(&output(&max, 160, 120)).is_ok());
    }

    #[test]
    fn exact_field_set_denies_unknown() {
        assert!(validate_output(&valid()).is_ok());
        let v = mutate(valid(), "extra", json!(1));
        assert_eq!(validate_output(&v), Err("invalid_viewport_image"));
        for f in FIELDS {
            let mut v = valid();
            v.as_object_mut().unwrap().remove(f);
            assert_eq!(validate_output(&v), Err("invalid_viewport_image"), "{f}");
        }
        assert_eq!(validate_output(&json!([])), Err("invalid_viewport_image"));
    }

    #[test]
    fn contract_constants_and_no_validity_claim() {
        for (key, val) in [
            ("kind", json!("other")),
            ("mime_type", json!("image/png")),
            ("scope", json!("whole_scene")),
            ("geometry_validity_verified", json!(true)),
        ] {
            assert_eq!(
                validate_output(&mutate(valid(), key, val)),
                Err("invalid_viewport_image"),
                "{key}"
            );
        }
    }

    #[test]
    fn rejects_urls_and_paths() {
        for bad in [
            "https://example.com/viewport.jpg",
            "/tmp/viewport.jpg",
            "C:\\shots\\viewport.jpg",
        ] {
            assert_eq!(
                validate_output(&output(bad, 160, 120)),
                Err("invalid_viewport_image"),
                "{bad}"
            );
        }
    }

    #[test]
    fn summary_strips_data_and_marks_visual_only() {
        let s = summary(&valid());
        assert!(s.get("data").is_none());
        assert_eq!(s["width"], json!(160));
        assert_eq!(s["height"], json!(120));
        assert_eq!(s["mime_type"], json!("image/jpeg"));
        assert_eq!(s["geometry_validity_verified"], json!(false));
        assert_eq!(s["visual_only"], json!(true));
    }

    fn text_of(msg: &Value) -> Option<&str> {
        msg["content"]
            .as_array()?
            .iter()
            .find_map(|c| c.get("text").and_then(Value::as_str))
    }

    #[test]
    fn openai_and_compatible_messages() {
        for p in [Provider::Openai, Provider::OpenaiCompatible] {
            let m = image_message(p, &valid()).unwrap();
            assert_eq!(m["role"], json!("user"));
            let c = m["content"].as_array().unwrap();
            assert_eq!(c[0]["type"], json!("text"));
            assert!(text_of(&m).unwrap().contains("active_viewport_only"));
            assert!(text_of(&m).unwrap().contains("no geometry-validity claim"));
            assert_eq!(c[1]["type"], json!("image_url"));
            assert_eq!(
                c[1]["image_url"]["url"]
                    .as_str()
                    .unwrap()
                    .strip_prefix("data:image/jpeg;base64,"),
                Some(FIXTURE)
            );
            assert_eq!(c[1]["image_url"]["detail"], json!("low"));
        }
    }

    #[test]
    fn responses_message() {
        let m = image_message(Provider::OpenaiResponses, &valid()).unwrap();
        let c = m["content"].as_array().unwrap();
        assert_eq!(c[0]["type"], json!("input_text"));
        assert_eq!(c[1]["type"], json!("input_image"));
        assert_eq!(
            c[1]["image_url"]
                .as_str()
                .unwrap()
                .strip_prefix("data:image/jpeg;base64,"),
            Some(FIXTURE)
        );
        assert_eq!(c[1]["detail"], json!("low"));
    }

    #[test]
    fn anthropic_message() {
        let m = image_message(Provider::Anthropic, &valid()).unwrap();
        let c = m["content"].as_array().unwrap();
        assert_eq!(c[0]["type"], json!("text"));
        assert_eq!(c[1]["type"], json!("image"));
        assert_eq!(c[1]["source"]["type"], json!("base64"));
        assert_eq!(c[1]["source"]["media_type"], json!("image/jpeg"));
        assert_eq!(c[1]["source"]["data"], json!(FIXTURE));
    }

    #[test]
    fn image_message_rejects_invalid_for_all_providers() {
        let bad = mutate(valid(), "geometry_validity_verified", json!(true));
        for p in [
            Provider::Openai,
            Provider::OpenaiCompatible,
            Provider::OpenaiResponses,
            Provider::Anthropic,
        ] {
            assert_eq!(image_message(p, &bad), Err("invalid_viewport_image"));
        }
    }

    fn context() -> crate::modeling::Context {
        crate::modeling::Context {
            document_session: "doc-session-1".into(),
            fingerprint: "a".repeat(64),
            units: "Millimeters".into(),
            tolerance: 0.001,
            command_idle: true,
            undo_ready: true,
            layer_available: true,
            undo_top_serial: 0,
        }
    }

    fn session(conversation: u64, generation: u64) -> Token {
        Token {
            conversation,
            generation,
            request: 0,
        }
    }

    #[test]
    fn mcp_schema_and_validation_refuse_paths_urls_and_extra_fields() {
        for result_only in [false, true] {
            let s = mcp_schema(result_only);
            assert_eq!(s["additionalProperties"], json!(false));
            assert_eq!(s["required"], json!(["request_id"]));
        }
        assert!(validate_mcp(json!({"request_id": "view_01-a"}).as_object().unwrap()).is_ok());
        for bad in [
            json!({}),
            json!({"request_id": ""}),
            json!({"request_id": "../secret"}),
            json!({"request_id": "a".repeat(97)}),
            json!({"request_id": "ok", "path": "/tmp/shot.jpg"}),
            json!({"request_id": "ok", "url": "https://example.com/shot.jpg"}),
            json!({"request_id": "ok", "width": 320, "height": 240}),
            json!({"request_id": "ok", "pane": "all"}),
        ] {
            assert_eq!(
                validate_mcp(bad.as_object().unwrap()),
                Err("invalid_viewport_arguments"),
                "{bad}"
            );
        }
        // Default read-only catalog must still refuse capture_view tools.
        for name in ["narwhal.capture_view", "narwhal.capture_view_result"] {
            assert!(
                crate::catalog::validate_read(
                    name,
                    json!({"request_id": "ok"}).as_object().unwrap()
                )
                .is_err()
            );
            assert!(
                crate::modeling::validate_mcp(
                    name,
                    json!({"request_id": "ok"}).as_object().unwrap()
                )
                .is_ok()
            );
        }
    }

    #[test]
    fn external_gate_one_use_consent_lifecycle_and_replay_refusal() {
        let mut gate = ExternalGate::default();
        let own = session(1, 1);
        let ctx = context();

        let staged = gate
            .stage(own.clone(), "shot_1".into(), ctx.clone())
            .unwrap();
        assert_eq!(staged["status"], json!("awaiting_local_consent"));
        assert_eq!(staged["shared"], json!(false));
        assert_eq!(staged["poll_tool"], json!("narwhal.capture_view_result"));

        // Replay of same request_id is refused.
        assert_eq!(
            gate.stage(own.clone(), "shot_1".into(), ctx.clone()),
            Err("visual_replayed_or_budget")
        );
        // Consume before consent is refused.
        assert_eq!(
            gate.consume(&own, "shot_1", &ctx),
            Err("visual_approval_required")
        );
        // Finish before consume is refused.
        assert_eq!(
            gate.finish(&own, "shot_1", &ctx, valid()),
            Err("visual_decision_spent")
        );
        // Lookup while awaiting consent reports awaiting_local_consent, shared=false.
        let pending = gate.lookup(&own, "shot_1").unwrap();
        assert_eq!(pending["status"], json!("awaiting_local_consent"));
        assert_eq!(pending["shared"], json!(false));

        // Approve once.
        let approved = gate.decide(&own, "shot_1", &ctx, true).unwrap();
        assert_eq!(approved["status"], json!("visual_approved"));
        assert_eq!(approved["allowed"], json!(true));
        // Second decide is refused.
        assert_eq!(
            gate.decide(&own, "shot_1", &ctx, true),
            Err("visual_decision_spent")
        );
        assert_eq!(
            gate.lookup(&own, "shot_1").unwrap()["status"],
            json!("capturing")
        );

        // Consume once.
        let consumed = gate.consume(&own, "shot_1", &ctx).unwrap();
        assert_eq!(consumed["status"], json!("visual_consumed"));
        assert_eq!(consumed["scope"], json!("active_viewport_only"));
        // Second consume is refused (one-use).
        assert_eq!(
            gate.consume(&own, "shot_1", &ctx),
            Err("visual_approval_required")
        );

        // Finish with validated image.
        let done = gate.finish(&own, "shot_1", &ctx, valid()).unwrap();
        assert_eq!(done["status"], json!("visual_recorded"));
        assert_eq!(done["result"]["is_error"], json!(false));
        assert_eq!(done["result"]["output"], valid());

        // Subsequent finish, abort, decide, consume, and replay are all refused.
        assert_eq!(
            gate.finish(&own, "shot_1", &ctx, valid()),
            Err("visual_decision_spent")
        );
        assert_eq!(
            gate.abort(&own, "shot_1", "visual_cancelled"),
            Err("visual_decision_spent")
        );
        assert_eq!(
            gate.decide(&own, "shot_1", &ctx, false),
            Err("visual_decision_spent")
        );
        assert_eq!(
            gate.stage(own.clone(), "shot_1".into(), ctx.clone()),
            Err("visual_replayed_or_budget")
        );

        // Lookup returns canonical finished result.
        let polled = gate.lookup(&own, "shot_1").unwrap();
        assert_eq!(polled["status"], json!("finished"));
        assert_eq!(polled["result"], done["result"]);
    }

    #[test]
    fn external_gate_owner_binding_staleness_decline_invalid_image_and_expiry() {
        let mut gate = ExternalGate::default();
        let own = session(1, 1);
        let foreign = session(2, 1);
        let stale_gen = session(1, 2);
        let ctx = context();
        let mut changed_doc = context();
        changed_doc.fingerprint = "b".repeat(64);

        // Owner/session binding: foreign client or stale generation cannot decide, consume, finish, abort, or lookup.
        gate.stage(own.clone(), "bound".into(), ctx.clone())
            .unwrap();
        for other in [&foreign, &stale_gen] {
            assert_eq!(gate.lookup(other, "bound"), Err("visual_context_stale"));
            assert_eq!(
                gate.decide(other, "bound", &ctx, true),
                Err("visual_context_stale")
            );
            assert_eq!(
                gate.consume(other, "bound", &ctx),
                Err("visual_context_stale")
            );
            assert_eq!(
                gate.abort(other, "bound", "visual_cancelled"),
                Err("visual_context_stale")
            );
        }

        // Document change before decide invalidates attempt and records canonical stale error.
        assert_eq!(
            gate.decide(&own, "bound", &changed_doc, true),
            Err("visual_context_stale")
        );
        let polled = gate.lookup(&own, "bound").unwrap();
        assert_eq!(polled["status"], json!("finished"));
        assert_eq!(polled["result"]["is_error"], json!(true));
        assert_eq!(
            polled["result"]["output"]["code"],
            json!("visual_context_stale")
        );
        assert_eq!(polled["result"]["output"]["shared"], json!(false));

        // Decline records canonical non-shared result and cannot be consumed.
        gate.stage(own.clone(), "declined".into(), ctx.clone())
            .unwrap();
        let declined = gate.decide(&own, "declined", &ctx, false).unwrap();
        assert_eq!(declined["status"], json!("visual_declined"));
        assert_eq!(declined["result"]["is_error"], json!(true));
        assert_eq!(
            declined["result"]["output"]["code"],
            json!("viewport_sharing_declined")
        );
        assert_eq!(
            gate.consume(&own, "declined", &ctx),
            Err("visual_decision_spent")
        );

        // Invalid image on finish is refused and closes the consumed attempt with canonical error.
        gate.stage(own.clone(), "bad_img".into(), ctx.clone())
            .unwrap();
        gate.decide(&own, "bad_img", &ctx, true).unwrap();
        gate.consume(&own, "bad_img", &ctx).unwrap();
        let bad = mutate(valid(), "width", json!(321));
        assert_eq!(
            gate.finish(&own, "bad_img", &ctx, bad),
            Err("invalid_viewport_image")
        );
        let polled = gate.lookup(&own, "bad_img").unwrap();
        assert_eq!(polled["status"], json!("finished"));
        assert_eq!(
            polled["result"]["output"]["code"],
            json!("invalid_viewport_image")
        );
        assert_eq!(polled["result"]["output"]["shared"], json!(false));

        // Document change during capture (between consume and finish) drops the image.
        gate.stage(own.clone(), "stale_finish".into(), ctx.clone())
            .unwrap();
        gate.decide(&own, "stale_finish", &ctx, true).unwrap();
        gate.consume(&own, "stale_finish", &ctx).unwrap();
        assert_eq!(
            gate.finish(&own, "stale_finish", &changed_doc, valid()),
            Err("visual_context_stale")
        );
        let polled = gate.lookup(&own, "stale_finish").unwrap();
        assert_eq!(polled["status"], json!("finished"));
        assert_eq!(
            polled["result"]["output"]["code"],
            json!("visual_context_stale")
        );

        // Expiry on lookup transitions to finished visual_expired.
        gate.stage(own.clone(), "expired".into(), ctx.clone())
            .unwrap();
        gate.attempts.get_mut("expired").unwrap().deadline =
            Instant::now() - Duration::from_secs(1);
        let polled = gate.lookup(&own, "expired").unwrap();
        assert_eq!(polled["status"], json!("finished"));
        assert_eq!(polled["result"]["output"]["code"], json!("visual_expired"));
        assert_eq!(polled["result"]["output"]["shared"], json!(false));

        // Abort sanitizes unknown codes and cannot be replayed.
        gate.stage(own.clone(), "aborted".into(), ctx.clone())
            .unwrap();
        let aborted = gate
            .abort(&own, "aborted", "raw_internal_exception_path")
            .unwrap();
        assert_eq!(
            aborted["result"]["output"]["code"],
            json!("viewport_capture_unavailable")
        );
        assert_eq!(
            gate.consume(&own, "aborted", &ctx),
            Err("visual_decision_spent")
        );

        // Clear removes all attempts.
        gate.clear();
        assert_eq!(gate.lookup(&own, "aborted"), Err("visual_not_found"));
    }

    #[test]
    fn external_gate_enforces_attempt_budget() {
        let mut gate = ExternalGate::default();
        let own = session(1, 1);
        let ctx = context();
        for i in 0..64 {
            gate.stage(own.clone(), format!("req_{i}"), ctx.clone())
                .unwrap();
        }
        assert_eq!(
            gate.stage(own, "req_64".into(), ctx),
            Err("visual_replayed_or_budget")
        );
    }

    #[test]
    fn conversation_build_mode_is_not_image_consent_and_trace_redacts_image() {
        let binding = crate::conversation::Binding {
            config: crate::conversation::Config {
                provider_id: Provider::OpenaiCompatible,
                model: "mcp-local-reviewed".into(),
                endpoint: "http://localhost/v1".into(),
                credential_env: "NARWHAL_TEST_KEY".into(),
                allow_insecure_remote: false,
                include_selection: false,
            },
            document_context: "doc-session-1".into(),
            allow_reads: true,
        };
        let mut conv = crate::conversation::Conversation::new(1, binding.clone()).unwrap();
        // Enable Build mode for modeling: must NOT auto-approve viewport image sharing.
        conv.modeling_mode(crate::modeling::Mode::Build).unwrap();
        let ctx = context();
        let staged = conv
            .external_visual(binding.clone(), "build_mode_shot".into(), ctx.clone())
            .unwrap();
        assert_eq!(staged["status"], json!("awaiting_local_consent"));
        assert_eq!(staged["shared"], json!(false));
        assert_eq!(
            conv.consume_external_visual(binding.clone(), "build_mode_shot".into(), ctx.clone()),
            Err("visual_approval_required")
        );
        // Approve, consume, finish.
        conv.decide_external_visual(binding.clone(), "build_mode_shot".into(), ctx.clone(), true)
            .unwrap();
        conv.consume_external_visual(binding.clone(), "build_mode_shot".into(), ctx.clone())
            .unwrap();
        let done = conv
            .finish_external_visual(
                binding.clone(),
                "build_mode_shot".into(),
                ctx.clone(),
                valid(),
            )
            .unwrap();
        assert_eq!(done["result"]["output"]["data"], json!(FIXTURE));
        // Diagnostics trace must never retain image payload bytes.
        let trace_json = conv.trace.snapshot().to_string();
        assert!(!trace_json.contains(FIXTURE));
        // Cancel clears pending external visual consent.
        conv.external_visual(binding.clone(), "cancel_shot".into(), ctx.clone())
            .unwrap();
        conv.cancel();
        assert_eq!(
            conv.external_visual_result(binding, "cancel_shot".into()),
            Err("visual_not_found")
        );
    }
}
