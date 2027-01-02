// SPDX-License-Identifier: GPL-3.0-or-later
//! The AI Assistant for the native host: the conversation is automation_core's workflow
//! session (`narwhal_workflow_json`, the same Rust session the Blender host drives from
//! narwhal3d/ai_assistant.py `WorkflowSession`), the HTTP turn is automation_core's
//! native transport (`http_send_turn`, as narwhal3d/ai_transport.py `send_turn_native`),
//! and every tool call runs through `narwhal_host_automation` -- the same tools the MCP
//! link serves:
//!
//! * a call the session answers itself (`resolve_call` kind `result` with an output) is
//!   returned as it is;
//! * a read (`result` naming a tool) runs that MCP read tool against the document;
//! * a modeling batch (`modeling_batch`, the model's `narwhal_model`) is staged as the
//!   MCP `narwhal.model` call: NOTHING changes until the person approves it locally, and
//!   an approved batch is ONE Undo record (`HostAutomation::decide`);
//! * the modeling designs (`revolved_profile_design`, `negative_space_design`) are
//!   compiled by the session (`stage_modeling`) and staged the same way;
//! * a viewport image (`viewport_capture`) is shared only after the person allows it
//!   on a card (`decide_visual`, once per call); the App renders the active view;
//! * an export (`local_export`) writes only to a NEW file the person picks; cancelling
//!   the picker declines it (`consume_export` / `finish_export`);
//! * a circle proposal (`proposal_only`) is shown and retired, never executed;
//! * a box proposal (`box_proposal`) waits on its own approval card; an approved box is
//!   created by the App as ONE exact solid and ONE Undo record "AI Box" (MEASURED
//!   ai_box.publish), a declined one creates nothing;
//! * the session's own answers (`rail_pipe_design`, `candidate_diff`, the clarified
//!   parameter template/answers with the document's units) are returned as they are;
//! * the exact reads (`geometry_measurement`, `clearance_report`, `curve_samples`,
//!   `curve_comparison`, `curve_detail_page`, `recipe_lineage`) measure the document's
//!   exact geometry (OCCT, openNURBS evaluation; [`reads`]) with no card, as the Blender
//!   host does;
//! * `frame_objects` / `select_objects` wait for the App, which owns the views and the
//!   selection ([`Assistant::host_request`], [`Assistant::deliver_host`]);
//! * `loft_input_report` and `surface_samples` read the exact document geometry
//!   ([`sections`], [`surfaces`]);
//! * `pinned_read` reads object summaries between context captures ([`pinned`]);
//! * `geometry_inspection` inspects one object's exact geometry ([`inspect`]), and
//!   `verify_geometry` measures it fresh with its revision witness ([`verify`]);
//! * `resume_reconciliation` reads the current document for the session's resume
//!   reconciliation ([`resume`]);
//! * `context_pack_request` gathers trusted reads for the session's bounded context
//!   pack ([`context_pack`]);
//! * any other kind is answered as not implemented in the native host (never faked).
//!
//! Settings are the Blender host's `ai_config` preference (provider, model, endpoint,
//! the NAME of the environment variable holding the API key, insecure-remote opt-in).
//! The key itself is read from that variable only when a turn is sent and is never
//! stored, shown or logged (MEASURED ai_assistant.py module doc).
//!
//! Transport is a trait so tests run with a fake: no network in tests.

use narwhal_automation::host_service::Outcome;
use narwhal_host_automation::{HostAutomation, HostFacts};
use narwhal_host_document as hd;
use serde_json::{json, Value};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

mod context_pack;
mod inspect;

/// The host's exact `narwhal.inspect` for the MCP session: the in-app agent's
/// `narwhal_inspect` facts (MEASURED ai_modeling.py `inspect_object`, edges included).
/// A failed exact measurement answers `exact_measurement_unavailable`, never an estimate.
pub struct HostInspector;
impl narwhal_host_automation::Inspector for HostInspector {
    fn inspect(
        &self,
        doc: &hd::Document,
        object_id: &str,
        revision: Option<String>,
    ) -> Result<Value, &'static str> {
        Ok(
            inspect::inspect_object(doc, object_id, true, true, true, revision.map(Value::from))
                .unwrap_or_else(|_| {
                    json!({"object_id":object_id,"available":false,
                        "code":"exact_measurement_unavailable"})
                }),
        )
    }
}
mod pinned;
pub(crate) mod reads;
mod resume;
mod sections;
mod surfaces;
mod verify;

/// `(id, label)` in the Blender host's order (MEASURED ai_assistant.PROVIDERS).
pub const PROVIDERS: [(&str, &str); 4] = [
    ("openai", "OpenAI Chat Completions"),
    ("anthropic", "Anthropic"),
    ("openai_compatible", "OpenAI-compatible / LM Studio"),
    ("openai_responses", "OpenAI Responses"),
];

/// Room for one turn's tool results: the session's budget is 16384 bytes for the whole array.
const MAX_TURN_RESULT_BYTES: usize = 15_000;

/// MEASURED ai_assistant.DEFAULT_ENDPOINTS.
pub fn default_endpoint(provider: &str) -> &'static str {
    match provider {
        "anthropic" => "https://api.anthropic.com",
        "openai_compatible" => "http://127.0.0.1:1234/v1",
        _ => "https://api.openai.com/v1",
    }
}

/// MEASURED ai_assistant.DEFAULT_CREDENTIAL_ENVS.
pub fn default_credential_env(provider: &str) -> &'static str {
    match provider {
        "anthropic" => "ANTHROPIC_API_KEY",
        "openai_compatible" => "LM_STUDIO_API_KEY",
        _ => "OPENAI_API_KEY",
    }
}

/// The provider settings (the `ai_config` preference).
#[derive(Clone, Debug, PartialEq)]
pub struct AiConfig {
    pub provider_id: String,
    pub model: String,
    pub endpoint: String,
    pub credential_env: String,
    pub allow_insecure_remote: bool,
    /// The person lets the assistant read the document and propose changes (the
    /// Blender host's "include selection" consent, preference `ai_include_selection`).
    /// Without it the model gets no tools.
    pub include_selection: bool,
    /// OpenAI-compatible: prefer shorter reasoning (preference
    /// `ai_compatible_short_reasoning`; the workflow's `compatible_short_reasoning`).
    pub short_reasoning: bool,
}

impl Default for AiConfig {
    fn default() -> Self {
        let p = "openai_compatible";
        Self {
            provider_id: p.into(),
            model: String::new(),
            endpoint: default_endpoint(p).into(),
            credential_env: default_credential_env(p).into(),
            allow_insecure_remote: false,
            include_selection: false,
            short_reasoning: false,
        }
    }
}

impl AiConfig {
    /// The saved `ai_config`, if the preferences file has a valid one.
    pub fn from_prefs(data: &Value) -> Option<Self> {
        let v = data.get("ai_config")?;
        let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        let c = AiConfig {
            provider_id: text("provider_id")?,
            model: text("model").unwrap_or_default(),
            endpoint: text("endpoint")?,
            credential_env: text("credential_env").unwrap_or_default(),
            allow_insecure_remote: v
                .get("allow_insecure_remote")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            include_selection: data
                .get("ai_include_selection")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            short_reasoning: data
                .get("ai_compatible_short_reasoning")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        };
        PROVIDERS
            .iter()
            .any(|(id, _)| *id == c.provider_id)
            .then_some(c)
    }

    /// Whether the key's environment variable is set (never its value).
    pub fn credential_configured(&self) -> bool {
        !self.credential_env.is_empty()
            && std::env::var_os(&self.credential_env).is_some_and(|v| !v.is_empty())
    }

    /// The `ai_config` preference value.
    pub fn to_prefs(&self) -> Value {
        json!({"provider_id":self.provider_id,"model":self.model,"endpoint":self.endpoint,
            "credential_env":self.credential_env,
            "allow_insecure_remote":self.allow_insecure_remote})
    }

    fn binding(&self, document: &str) -> Value {
        json!({"config":{"provider_id":self.provider_id,"model":self.model,
                "endpoint":self.endpoint,"credential_env":self.credential_env,
                "allow_insecure_remote":self.allow_insecure_remote,
                "include_selection":self.include_selection},
            "document_context":document,"allow_reads":true})
    }
}

/// The Python settings popup's `validated_config` (ai_assistant `set_provider` /
/// `validate_endpoint` / `ProviderConfig`): Err((field, message)) names the field
/// to focus -- "endpoint", "model" or "credential_env".
pub fn validate_settings(c: &AiConfig) -> Result<(), (&'static str, String)> {
    let bad = |f: &'static str, m: &str| Err((f, m.to_string()));
    if c.endpoint.trim().is_empty() {
        return bad("endpoint", "Enter api endpoint.");
    }
    if c.credential_env.trim().is_empty() {
        return bad("credential_env", "Enter api key environment variable.");
    }
    if c.model.chars().count() > 200 || c.model.chars().any(|ch| (ch as u32) < 32) {
        return bad("model", "invalid AI model name");
    }
    if !c
        .credential_env
        .chars()
        .all(|ch| ch == '_' || ch.is_alphanumeric())
    {
        return bad(
            "credential_env",
            "credential_env must be an environment-variable name",
        );
    }
    let e = c.endpoint.trim();
    let (scheme, rest) = match e.split_once("://") {
        Some((s, r)) if s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https") => {
            (s.to_ascii_lowercase(), r)
        }
        _ => return bad("endpoint", "AI endpoint must be an http:// or https:// URL"),
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.contains('@') {
        return bad("endpoint", "AI endpoint must not contain credentials");
    }
    if e.contains('?') || e.contains('#') {
        return bad(
            "endpoint",
            "AI endpoint must not contain a query or fragment",
        );
    }
    let (host, port) = match authority.strip_prefix('[') {
        Some(v6) => match v6.split_once(']') {
            Some((h, p)) => (h.to_string(), p.strip_prefix(':')),
            None => return bad("endpoint", "AI endpoint must be an http:// or https:// URL"),
        },
        None => match authority.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None => (authority.to_string(), None),
        },
    };
    if host.is_empty() {
        return bad("endpoint", "AI endpoint must be an http:// or https:// URL");
    }
    if port.is_some_and(|p| p.parse::<u16>().is_err()) {
        return bad("endpoint", "AI endpoint has an invalid port");
    }
    let host = host.to_ascii_lowercase();
    let loopback = host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if scheme == "http" && !loopback && !c.allow_insecure_remote {
        return bad(
            "endpoint",
            "remote AI endpoints require HTTPS or explicit insecure opt-in",
        );
    }
    Ok(())
}

/// One workflow exchange through the C ABI (in-process). Err: a local refusal code.
/// The box approval card (MEASURED ui.py NARWHAL_OT_ai_box_approval: `bl_label` and
/// `draw`). Its text never starts "Approve AI change", so Build mode never approves it.
fn box_card(proposal: &Value) -> String {
    let nums = |k: &str| -> Vec<String> {
        proposal["arguments"][k]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|v| g(v.as_f64().unwrap_or(f64::NAN)))
                    .collect()
            })
            .unwrap_or_default()
    };
    format!(
        "Create this box? One new world-aligned solid. Selected objects are not modified. \
         Origin (world XYZ): {}. Size (X/Y/Z): {} {}. One Undo step: AI Box. Cancel creates \
         nothing.",
        nums("origin").join(", "),
        nums("size").join(" \u{d7} "),
        proposal["expected"]["units"].as_str().unwrap_or("")
    )
}

/// Python `f"{v:g}"`: six significant digits, no trailing zeros.
fn g(v: f64) -> String {
    if !v.is_finite() {
        return format!("{v}");
    }
    if v == 0.0 {
        return "0".into();
    }
    // The exponent after rounding to six significant digits, as `%g` decides it.
    let sci = format!("{v:.5e}");
    let (m, e) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = e.parse().unwrap_or(0);
    if !(-4..6).contains(&exp) {
        let m = m.trim_end_matches('0').trim_end_matches('.');
        return format!("{m}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    let s = format!("{:.*}", (5 - exp).max(0) as usize, v);
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

pub fn rpc(handle: u64, request: &Value) -> Result<Value, String> {
    let raw = serde_json::to_vec(request).map_err(|e| e.to_string())?;
    let mut out = vec![0u8; 524_288];
    // Owned, non-overlapping buffers of the sizes the ABI requires.
    let n = unsafe {
        narwhal_automation::narwhal_workflow_json(
            handle,
            raw.as_ptr(),
            raw.len(),
            out.as_mut_ptr(),
            out.len(),
        )
    };
    if n <= 0 || n as usize > out.len() {
        return Err("workflow_backend_failed".into());
    }
    let v: Value = serde_json::from_slice(&out[..n as usize]).map_err(|e| e.to_string())?;
    if v["status"] == "failed" && v.get("token").is_none() {
        return Err(v["code"].as_str().unwrap_or("failed").to_string());
    }
    Ok(v)
}

/// Sends one prepared turn; returns `{"raw": text}` or `{"failure": code}`.
pub trait Transport: Send + Sync {
    fn send(&self, handle: u64, ready: &Value, key: Option<String>) -> Value;
}

/// automation_core's native HTTP transport (`http_send_turn`).
pub struct NativeHttp;

impl Transport for NativeHttp {
    fn send(&self, handle: u64, ready: &Value, key: Option<String>) -> Value {
        let reply = rpc(
            handle,
            &json!({"op":"http_send_turn","token":ready["token"],"binding":ready["binding"],
                "body":ready["body"],"timeout_ms":ready["timeout_ms"],"api_key":key,
                "require_active_session":true}),
        );
        match reply {
            Ok(r) if r["failure"].is_null() && r["raw"].is_string() => json!({"raw":r["raw"]}),
            Ok(r) => json!({"failure":r["failure"].as_str().unwrap_or("transport_failed")}),
            Err(e) => json!({"failure":e}),
        }
    }
}

/// One line of the conversation view.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// "user", "assistant" or "status".
    pub role: &'static str,
    pub text: String,
}

/// What a frame of servicing did.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Step {
    /// The view changed (repaint).
    pub redraw: bool,
    /// The document changed (refresh the display).
    pub document: bool,
}

struct Call {
    id: String,
}

/// What waits for the person (one at a time; the turn is paused until it is answered).
enum Pending {
    /// A staged modeling batch: (call id, workflow ticket, MCP request id).
    Modeling(String, Value, String),
    /// A viewport image the model asked for: (call id, document context when asked).
    Visual(String, Value),
    /// Sharing allowed; the App renders the active view and hands it to
    /// [`Assistant::deliver_capture`]: (call id, document context when asked).
    Capture(String, Value),
    /// A view/selection change the App makes (it owns the viewports and the selection):
    /// (call id, kind `frame_objects` / `select_objects`, the call's arguments).
    Host(String, &'static str, Value),
    /// A box proposal waiting for the person's approval: (call id, staged proposal).
    Box(String, Value),
}

/// The person's answer to "where should this AI export go?".
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    /// A path the person chose (it must not exist yet).
    Path(std::path::PathBuf),
    /// The person cancelled the picker: the export is declined.
    Cancelled,
    /// No picker could be shown (headless, no dialogs).
    Unavailable,
}

/// Asks the person for a NEW destination; the argument is the file extension.
pub type ExportPicker = Box<dyn FnMut(&str) -> Pick>;

/// The assistant: one workflow session bound to one document context.
pub struct Assistant {
    handle: u64,
    config: AiConfig,
    document: String,
    pub lines: Vec<Line>,
    /// "idle", "sending", "review" or "error".
    pub status: &'static str,
    auto: HostAutomation,
    transport: Arc<dyn Transport>,
    worker: Option<Receiver<Value>>,
    ready: Option<Value>,
    token: Option<Value>,
    calls: Vec<Call>,
    rows: Vec<Value>,
    /// What waits for the person's decision.
    reviewing: Option<Pending>,
    request_seq: u64,
    export_picker: Option<ExportPicker>,
    /// How many `narwhal_create_box` calls the current turn holds (MEASURED ui.py
    /// `_ai_read_results`: more than one is refused `one_box_per_approval_request`).
    box_calls: usize,
    /// A `narwhal_events_wait` call (#1262) is asked again on the next frame.
    waiting: bool,
}

impl Assistant {
    pub fn new(
        config: AiConfig,
        document: &str,
        version: &str,
        transport: Arc<dyn Transport>,
        producer: Box<dyn narwhal_host_automation::Producer>,
    ) -> Result<Self, String> {
        let created = rpc(
            0,
            &json!({"op":"create","binding":config.binding(document)}),
        )?;
        let handle = created["handle"]
            .as_u64()
            .ok_or("workflow_backend_failed")?;
        let mut auto = HostAutomation::new(version, document, true).map_err(|e| e.to_string())?;
        auto.set_producer(producer);
        auto.set_inspector(Box::new(HostInspector));
        Ok(Self {
            handle,
            config,
            document: document.into(),
            lines: Vec::new(),
            status: "idle",
            auto,
            transport,
            worker: None,
            ready: None,
            token: None,
            calls: Vec::new(),
            rows: Vec::new(),
            reviewing: None,
            request_seq: 0,
            export_picker: None,
            box_calls: 0,
            waiting: false,
        })
    }

    pub fn config(&self) -> &AiConfig {
        &self.config
    }

    /// How an AI export asks for its destination (none: exports are unavailable).
    pub fn set_export_picker(&mut self, picker: ExportPicker) {
        self.export_picker = Some(picker);
    }

    /// Whether an allowed viewport image waits to be rendered by the App.
    pub fn wants_capture(&self) -> bool {
        matches!(self.reviewing, Some(Pending::Capture(..)))
    }

    /// The pending card's text (the decision the person must make).
    pub fn review_text(&self) -> Option<String> {
        match &self.reviewing {
            // MEASURED ui.py NARWHAL_OT_ai_visual_consent.draw.
            Some(Pending::Visual(..)) => {
                return Some(
                    "Share active viewport image? Send a small JPEG of the active viewport \
                     to your provider. Visible document objects are included; other panes \
                     are not. This applies once."
                        .into(),
                )
            }
            // MEASURED ui.py NARWHAL_OT_ai_box_approval (title, then draw's four lines).
            Some(Pending::Box(_, p)) => return Some(box_card(p)),
            Some(Pending::Capture(..) | Pending::Host(..)) => return None,
            _ => {}
        }
        self.auto.pending_review().map(|r| {
            let steps = r.summary["steps"]
                .as_array()
                .map(|s| {
                    s.iter()
                        .map(|x| {
                            format!(
                                "{} {}",
                                x["op"].as_str().unwrap_or("?"),
                                x["name"].as_str().unwrap_or("")
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            if steps.is_empty() {
                format!("Approve AI change: {}", r.label)
            } else {
                format!("Approve AI change: {} ({steps})", r.label)
            }
        })
    }

    fn say(&mut self, role: &'static str, text: impl Into<String>) {
        let text = text.into();
        if !text.is_empty() {
            self.lines.push(Line { role, text });
        }
    }

    fn binding(&self) -> Value {
        self.config.binding(&self.document)
    }

    /// Sends the person's message (None: continue after tool results).
    pub fn ask(&mut self, text: Option<&str>) -> Result<(), String> {
        if self.busy() || self.reviewing.is_some() {
            return Err("the assistant is busy".into());
        }
        if self.config.model.trim().is_empty() {
            return Err("choose a model in the AI settings first".into());
        }
        let ready = rpc(
            self.handle,
            &json!({"op":"begin","binding":self.binding(),"text":text,"context":null,
                "timeout_ms":120_000,"max_tokens":4096}),
        )?;
        if let Some(t) = text {
            self.say("user", t);
        }
        let key = std::env::var(&self.config.credential_env)
            .ok()
            .filter(|k| !k.is_empty());
        let (tx, rx) = channel();
        let transport = self.transport.clone();
        let (handle, sent) = (self.handle, ready.clone());
        std::thread::spawn(move || {
            let _ = tx.send(transport.send(handle, &sent, key));
        });
        self.ready = Some(ready);
        self.worker = Some(rx);
        self.status = "sending";
        Ok(())
    }

    /// One frame: takes a finished turn and runs its tool calls.
    pub fn poll(&mut self, doc: &mut hd::Document, facts: &HostFacts) -> Step {
        let mut step = Step::default();
        self.auto.observe(doc, facts);
        if std::mem::take(&mut self.waiting) {
            // The change feed's wait (#1262) is asked again; it goes on or it is answered.
            step.document = self.run_calls(doc, facts);
            step.redraw = !self.waiting;
            return step;
        }
        let Some(rx) = &self.worker else {
            return step;
        };
        let Ok(reply) = rx.try_recv() else {
            return step;
        };
        self.worker = None;
        step.redraw = true;
        let ready = self.ready.take().unwrap_or(Value::Null);
        let done = rpc(
            self.handle,
            &json!({"op":"complete","token":ready["token"],"binding":self.binding(),
                "raw":reply["raw"],"failure":reply["failure"],"physical_http_cancelled":false}),
        );
        let done = match done {
            Ok(d) => d,
            Err(e) => {
                self.fail(&e);
                return step;
            }
        };
        match done["status"].as_str() {
            Some("completed") | Some("tool_calls") => {
                let text = done["presentation"]["text"]
                    .as_str()
                    .or(done["response"]["text"].as_str())
                    .unwrap_or("")
                    .to_string();
                self.say("assistant", text);
                self.token = Some(done["token"].clone());
                self.calls = done["response"]["tool_calls"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|c| Call {
                                id: c["id"].as_str().unwrap_or("").to_string(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                self.box_calls = done["response"]["tool_calls"].as_array().map_or(0, |a| {
                    a.iter()
                        .filter(|c| c["name"] == "narwhal_create_box")
                        .count()
                });
                self.calls.reverse();
                self.rows.clear();
                self.status = "idle";
                if !self.calls.is_empty() {
                    step.document |= self.run_calls(doc, facts);
                }
            }
            other => {
                let code = done["code"]
                    .as_str()
                    .or(other)
                    .unwrap_or("failed")
                    .to_string();
                self.fail(&code);
            }
        }
        step
    }

    fn fail(&mut self, code: &str) {
        self.status = "error";
        self.say("status", format!("AI request failed: {code}"));
    }

    /// Runs queued calls until one needs approval or all are answered.
    fn run_calls(&mut self, doc: &mut hd::Document, facts: &HostFacts) -> bool {
        let token = self.token.clone().unwrap_or(Value::Null);
        while let Some(call) = self.calls.pop() {
            let plan = rpc(
                self.handle,
                &json!({"op":"resolve_call","token":token,"binding":self.binding(),
                    "call_id":call.id}),
            );
            let plan = match plan {
                Ok(p) => p,
                Err(code) => {
                    self.rows
                        .push(json!({"call_id":call.id,"output":{"code":code},"is_error":true}));
                    continue;
                }
            };
            match plan["kind"].as_str() {
                Some("result") if plan.get("output").is_some() => {
                    // A pre-answered refusal (a declined capture) stays an error.
                    let is_error = plan["is_error"] == true;
                    self.rows.push(
                        json!({"call_id":call.id,"output":plan["output"],"is_error":is_error}),
                    );
                }
                // MEASURED ai_assistant.py read_tool_result: the compiled design is the
                // result as it is.
                Some("rail_pipe_design") if plan.get("output").is_some() => {
                    self.rows
                        .push(json!({"call_id":call.id,"output":plan["output"],"is_error":false}));
                }
                Some("candidate_diff") => {
                    let mut req = plan["arguments"].clone();
                    req["op"] = json!("compare_candidates");
                    let row = match rpc(self.handle, &req) {
                        Ok(v) => json!({"call_id":call.id,"output":v,"is_error":false}),
                        Err(code) => {
                            json!({"call_id":call.id,"output":{"code":code,"applied":false},"is_error":true})
                        }
                    };
                    self.rows.push(row);
                }
                Some(kind @ ("clarified_parameter_template" | "clarified_parameter_answers")) => {
                    let row = self.clarified(doc, facts, &token, &call.id, kind);
                    self.rows.push(row);
                }
                Some("box_proposal") => {
                    if let Some(row) = self.stage_box(doc, facts, &token, &call.id) {
                        self.rows.push(row);
                    } else {
                        return false;
                    }
                }
                Some("proposal_only") => {
                    let row = self.retire_proposal(&token, &call.id);
                    self.rows.push(row);
                }
                Some("local_export") => {
                    let row = self.export(doc, facts, &token, &call.id);
                    self.rows.push(row);
                }
                Some("viewport_capture") => {
                    // MEASURED ui.py: a capture always asks the person first.
                    let context = self.auto.modeling_context(doc, facts);
                    self.reviewing = Some(Pending::Visual(call.id.clone(), context));
                    self.status = "review";
                    self.say(
                        "status",
                        "Waiting for you to allow or decline sharing the view",
                    );
                    return false;
                }
                Some("application_read") if plan["tool"].is_string() => {
                    let tool = plan["tool"].as_str().unwrap_or("");
                    let args = plan["arguments"].to_string();
                    let row = match self.auto.execute(doc, facts, tool, args.as_bytes()) {
                        Outcome::Pending => {
                            self.calls.push(call);
                            self.waiting = true;
                            self.status = "sending";
                            return false;
                        }
                        // The session ends the turn when the results together pass its budget:
                        // refuse this one read by name instead.
                        Outcome::Result(bytes)
                            if bytes.len() + json!(self.rows).to_string().len()
                                > MAX_TURN_RESULT_BYTES =>
                        {
                            json!({"call_id":call.id,"output":{"code":"result_too_large"},"is_error":true})
                        }
                        Outcome::Result(bytes) => {
                            let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                            json!({"call_id":call.id,"output":v,"is_error":false})
                        }
                        Outcome::Error(code) => {
                            json!({"call_id":call.id,"output":{"code":code},"is_error":true})
                        }
                        Outcome::Revoked | Outcome::Failed => {
                            json!({"call_id":call.id,"output":{"code":"read_failed"},"is_error":true})
                        }
                    };
                    self.rows.push(row);
                }
                Some("modeling_batch" | "revolved_profile_design" | "negative_space_design") => {
                    if let Some(row) = self.stage_batch(doc, facts, &token, &call.id, &plan) {
                        self.rows.push(row);
                    } else {
                        return false;
                    }
                }
                Some(kind @ ("frame_objects" | "select_objects")) => {
                    // MEASURED ai_modeling.py frame_objects / select_objects: no consent
                    // card (view and selection only); the App performs it this frame.
                    let kind = if kind == "frame_objects" {
                        "frame_objects"
                    } else {
                        "select_objects"
                    };
                    self.reviewing = Some(Pending::Host(call.id, kind, plan["arguments"].clone()));
                    return false;
                }
                Some(
                    kind @ ("geometry_measurement"
                    | "clearance_report"
                    | "curve_samples"
                    | "curve_comparison"
                    | "curve_detail_page"
                    | "recipe_lineage"),
                ) => {
                    let row = self.exact_read(doc, facts, &call.id, kind, &plan["arguments"]);
                    self.rows.push(row);
                }
                Some("loft_input_report") => {
                    // MEASURED ai_assistant.py read_tool_result: any failure is
                    // `loft_input_report_unavailable`.
                    let before = self.auto.modeling_context(doc, facts);
                    let after = || self.auto.modeling_context(doc, facts);
                    let row = match sections::loft_input_report(
                        self.handle,
                        doc,
                        &before,
                        after,
                        &plan["arguments"],
                    ) {
                        Ok(v) => json!({"call_id":call.id,"output":v,"is_error":false}),
                        Err(_) => json!({"call_id":call.id,
                            "output":{"code":"loft_input_report_unavailable","available":false},
                            "is_error":true}),
                    };
                    self.rows.push(row);
                }
                Some("geometry_inspection") => {
                    // MEASURED ai_assistant.py read_tool_result: inspect_object with
                    // include_edges; any failure is `exact_measurement_unavailable`; an
                    // error unless `valid` (else `available`) is true.
                    let oid = plan["arguments"]["object_id"].as_str().unwrap_or("");
                    let rev = self.auto.revision_witness(doc, oid).map(Value::from);
                    let out = inspect::inspect_object(doc, oid, true, true, true, rev)
                        .unwrap_or_else(
                            |_| json!({"available":false,"code":"exact_measurement_unavailable"}),
                        );
                    let ok = out.get("valid").or(out.get("available")) == Some(&json!(true));
                    self.rows
                        .push(json!({"call_id":call.id,"output":out,"is_error":!ok}));
                }
                Some("verify_geometry") => {
                    // MEASURED ai_assistant.py read_tool_result: the fresh measurement
                    // (None when it cannot be taken) goes to the session's verifier.
                    let oid = plan["request"]["object_id"].as_str().unwrap_or("");
                    let ctx = self.auto.modeling_context(doc, facts);
                    let units = ctx["units"].as_str().unwrap_or("");
                    let measurement = verify::measure_current_geometry(doc, oid, units, |o| {
                        self.auto.revision_witness(doc, o)
                    });
                    let row = match rpc(
                        self.handle,
                        &json!({"op":"verify_geometry","token":token,"binding":self.binding(),
                            "call_id":call.id,"measurement":measurement}),
                    ) {
                        Ok(v) => json!({"call_id":call.id,"output":v,"is_error":false}),
                        Err(code) => {
                            json!({"call_id":call.id,"output":{"code":code},"is_error":true})
                        }
                    };
                    self.rows.push(row);
                }
                Some("context_pack_request") => {
                    // MEASURED ai_assistant.py read_tool_result: the Rust builder's
                    // exact pack, refused unless its ASCII JSON length is its
                    // `consumed_bytes` within its budget.
                    let (out, err) = context_pack::context_pack(
                        self.handle,
                        &mut self.auto,
                        doc,
                        facts,
                        &plan["arguments"],
                    );
                    self.rows
                        .push(json!({"call_id":call.id,"output":out,"is_error":err}));
                }
                Some("resume_reconciliation") => {
                    // MEASURED ai_assistant.py read_tool_result: the session's report,
                    // never an error; any failure is `resume_reconciliation_unavailable`.
                    let ctx = self.auto.modeling_context(doc, facts);
                    let binding = self.binding();
                    let row = match resume::reconcile_resume(
                        self.handle,
                        &binding,
                        doc,
                        &ctx,
                        &plan["arguments"],
                    ) {
                        Ok(v) => json!({"call_id":call.id,"output":v,"is_error":false}),
                        Err(_) => json!({"call_id":call.id,
                            "output":{"code":"resume_reconciliation_unavailable","available":false},
                            "is_error":true}),
                    };
                    self.rows.push(row);
                }
                Some("pinned_read") => {
                    // MEASURED ai_assistant.py read_tool_result: an error unless the
                    // status is `ok` or `closed`.
                    let binding = self.binding();
                    let ctx = || self.auto.modeling_context(doc, facts);
                    let out =
                        pinned::pinned_read(self.handle, &binding, doc, ctx, &plan["arguments"]);
                    let ok = out["status"] == "ok" || out["status"] == "closed";
                    self.rows
                        .push(json!({"call_id":call.id,"output":out,"is_error":!ok}));
                }
                Some("surface_samples") => {
                    // MEASURED ai_assistant.py read_tool_result: any failure is
                    // `surface_samples_unavailable`.
                    let before = self.auto.modeling_context(doc, facts);
                    let after = || self.auto.modeling_context(doc, facts);
                    let row = match surfaces::surface_samples(
                        self.handle,
                        doc,
                        &before,
                        after,
                        &plan["arguments"],
                    ) {
                        Ok(v) => json!({"call_id":call.id,"output":v,"is_error":false}),
                        Err(_) => json!({"call_id":call.id,
                            "output":{"code":"surface_samples_unavailable","available":false},
                            "is_error":true}),
                    };
                    self.rows.push(row);
                }
                other => {
                    let kind = other.unwrap_or("unknown");
                    self.rows.push(json!({"call_id":call.id,
                        "output":{"code":"not_implemented_in_native_host","kind":kind},
                        "is_error":true}));
                }
            }
        }
        self.finish_calls();
        false
    }

    /// Every call answered: hand the results back and continue the turn.
    fn finish_calls(&mut self) {
        let token = self.token.take().unwrap_or(Value::Null);
        let rows = std::mem::take(&mut self.rows);
        if let Err(e) = rpc(
            self.handle,
            &json!({"op":"results","token":token,"binding":self.binding(),"results":rows}),
        ) {
            self.fail(&e);
            return;
        }
        if let Err(e) = self.ask(None) {
            self.fail(&e);
        }
    }

    /// Stage a `narwhal_model` batch in BOTH Gates: the workflow session (which owns the
    /// call's receipt) and the MCP automation tools (which own execution and Undo).
    /// `None` = waiting for the person; `Some(row)` = refused, answer the model now.
    fn stage_batch(
        &mut self,
        doc: &mut hd::Document,
        facts: &HostFacts,
        token: &Value,
        call: &str,
        plan: &Value,
    ) -> Option<Value> {
        let refuse = |code: &str| {
            Some(json!({"call_id":call,"output":{"code":code,"applied":false},"is_error":true}))
        };
        let context = self.auto.modeling_context(doc, facts);
        let staged = match rpc(
            self.handle,
            &json!({"op":"stage_modeling","owner":token,"binding":self.binding(),
                "call_id":call,"context":context}),
        ) {
            Ok(v) => v,
            Err(code) => return refuse(&code),
        };
        if staged["status"] == "modeling_rejected" {
            return Some(staged["result"].clone());
        }
        let Some(ticket) = staged.get("ticket").cloned() else {
            return refuse("modeling_stage_failed");
        };
        self.request_seq += 1;
        let request_id = format!("ai-{}-{}", self.handle, self.request_seq);
        // The session's own batch: for a design kind it is the compiled design.
        let batch = match staged.get("batch") {
            Some(b) if b.is_object() => b.clone(),
            _ => plan["arguments"].clone(),
        };
        let args = json!({"request_id":request_id,"batch":batch}).to_string();
        let code = match self
            .auto
            .execute(doc, facts, "narwhal.model", args.as_bytes())
        {
            Outcome::Result(_) if self.auto.pending_review().is_some() => {
                self.reviewing = Some(Pending::Modeling(call.to_string(), ticket, request_id));
                self.status = "review";
                self.say("status", "Waiting for your approval of the change");
                return None;
            }
            Outcome::Result(b) => {
                // The automation tools refuse what the native host cannot build exactly
                // by name (`status: refused`, `code`).
                let v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
                v["code"]
                    .as_str()
                    .unwrap_or("modeling_not_staged")
                    .to_string()
            }
            Outcome::Error(code) => code.to_string(),
            Outcome::Pending | Outcome::Revoked | Outcome::Failed => {
                "automation_failed".to_string()
            }
        };
        // The automation tools refused: the workflow's ticket is declined and its own
        // receipt answers the model (the session checks the answer against it).
        let _ = self.workflow_decide(&ticket, doc, facts, false);
        self.say("status", format!("Change not staged: {code}"));
        match rpc(
            self.handle,
            &json!({"op":"modeling_result","ticket":ticket}),
        ) {
            Ok(v) if v["result"].is_object() => Some(v["result"].clone()),
            _ => refuse(&code),
        }
    }

    fn workflow_decide(
        &self,
        ticket: &Value,
        doc: &hd::Document,
        facts: &HostFacts,
        allow: bool,
    ) -> Result<(), String> {
        let current = self.auto.modeling_context(doc, facts);
        let binding = self.binding();
        rpc(
            self.handle,
            &json!({"op":"decide_modeling","ticket":ticket,"binding":binding,
                "current":current,"allow":allow}),
        )?;
        if allow {
            rpc(
                self.handle,
                &json!({"op":"consume_modeling","ticket":ticket,"binding":binding,"current":current}),
            )?;
        }
        Ok(())
    }

    /// The person's decision on the pending card: an approved batch runs as ONE Undo
    /// record; an allowed viewport image is then rendered by the App.
    pub fn decide(&mut self, doc: &mut hd::Document, facts: &HostFacts, allow: bool) -> Step {
        let (call, ticket, request_id) = match self.reviewing.take() {
            Some(Pending::Modeling(c, t, r)) => (c, t, r),
            Some(Pending::Visual(call, context)) => {
                return self.decide_visual(doc, facts, call, context, allow)
            }
            Some(Pending::Box(call, proposal)) => {
                return self.decide_box(doc, facts, call, proposal, allow)
            }
            other => {
                self.reviewing = other;
                return Step::default();
            }
        };
        let (before, revision) = (doc.undo_count(), doc.revision());
        let r = match self.workflow_decide(&ticket, doc, facts, allow) {
            Err(code) => {
                let _ = self.auto.decide(doc, facts, false);
                Err(code)
            }
            Ok(()) => self.auto.decide(doc, facts, allow).map_err(str::to_string),
        };
        if allow {
            // Publish the automation tools' own receipt to the workflow's ticket.
            let (output, is_error) = match &r {
                Ok(_) => {
                    let args = json!({"request_id":request_id}).to_string();
                    match self
                        .auto
                        .execute(doc, facts, "narwhal.model_result", args.as_bytes())
                    {
                        Outcome::Result(b) => {
                            let v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
                            (
                                v["result"]["output"].clone(),
                                v["result"]["is_error"] == true,
                            )
                        }
                        _ => (
                            json!({"code":"modeling_receipt_missing","applied":Value::Null}),
                            true,
                        ),
                    }
                }
                Err(code) => (json!({"code":code,"applied":false}), true),
            };
            if let Err(code) = rpc(
                self.handle,
                &json!({"op":"modeling_publication","ticket":ticket,"binding":self.binding(),
                    "output":output,"is_error":is_error}),
            ) {
                // The workflow refused the receipt: take the change back out (one record, or
                // every record an `undo_to` crossed, in either direction).
                while doc.undo_count() > before && doc.undo().is_ok() {}
                while doc.undo_count() < before && doc.redo().is_ok() {}
                self.fail(&code);
                return Step {
                    redraw: true,
                    document: true,
                };
            }
        }
        let row = match rpc(
            self.handle,
            &json!({"op":"modeling_result","ticket":ticket}),
        ) {
            Ok(v) => v["result"].clone(),
            Err(code) => json!({"call_id":call,"output":{"code":code},"is_error":true}),
        };
        // Undo and `undo_to` change the document without adding a record.
        let applied = doc.revision() != revision;
        self.say(
            "status",
            match (&r, allow) {
                (Ok(_), true) if applied => "Change approved and applied".to_string(),
                (Ok(_), true) => "Change approved but not applied".to_string(),
                (Ok(_), false) => "Change declined".to_string(),
                (Err(c), _) => format!("Change failed: {c}"),
            },
        );
        self.rows.push(row);
        self.status = "idle";
        let more = self.run_calls(doc, facts);
        Step {
            redraw: true,
            document: applied || more,
        }
    }

    /// The exact geometry reads (MEASURED ai_assistant.py `read_tool_result`), answered
    /// with the Blender host's output and error shapes.
    fn exact_read(
        &self,
        doc: &hd::Document,
        facts: &HostFacts,
        call: &str,
        kind: &str,
        args: &Value,
    ) -> Value {
        let f = reads::Facts::of(&self.auto.modeling_context(doc, facts), doc);
        let (output, is_error) = match kind {
            "geometry_measurement" => {
                let left = args["left"].as_str().unwrap_or("");
                let right = args["right"].as_str().unwrap_or("");
                let out = reads::measure_objects(doc, &f, left, right);
                let ok = out["available"] == true;
                (out, !ok)
            }
            "clearance_report" => {
                let after = || reads::Facts::of(&self.auto.modeling_context(doc, facts), doc);
                let out = reads::clearance_report(self.handle, doc, &f, after, args);
                let ok = out["available"] == true;
                (out, !ok)
            }
            "curve_samples" | "curve_comparison" => {
                let r = if kind == "curve_samples" {
                    reads::sample_curve(doc, &f, args)
                } else {
                    reads::compare_curves(self.handle, doc, &f, args)
                };
                match r {
                    Ok(v) => (v, false),
                    Err(_) => (
                        json!({"code":"curve_inspection_unavailable","available":false}),
                        true,
                    ),
                }
            }
            "curve_detail_page" => match reads::curve_detail_page(self.handle, doc, &f, args) {
                Ok(v) => (v, false),
                Err(code) => {
                    let code = if reads::CURVE_DETAIL_PAGE_CODES.contains(&code.as_str()) {
                        code
                    } else {
                        "curve_detail_page_unavailable".into()
                    };
                    (
                        json!({"code":code,"available":false,"geometry_changed":false}),
                        true,
                    )
                }
            },
            _ => {
                let oid = args["object_id"].as_str().unwrap_or("");
                let out = reads::recipe_lineage(self.handle, doc, oid).unwrap_or_else(
                    |_| json!({"available":false,"code":"recipe_lineage_unavailable"}),
                );
                let ok = out["available"] == true;
                (out, !ok)
            }
        };
        json!({"call_id":call,"output":output,"is_error":is_error})
    }

    /// One stateless exchange with this conversation's workflow session (the App's view
    /// framing asks it for the view basis and the perspective fit).
    pub fn session_rpc(&self, request: &Value) -> Result<Value, String> {
        rpc(self.handle, request)
    }

    /// The view/selection change the App must make for the turn to continue:
    /// (`frame_objects` / `select_objects`, the call's arguments).
    pub fn host_request(&self) -> Option<(&'static str, Value)> {
        match &self.reviewing {
            Some(Pending::Host(_, kind, args)) => Some((kind, args.clone())),
            _ => None,
        }
    }

    /// The App's answer to [`Assistant::host_request`] (Err: a refusal code) answers the
    /// call with the Blender host's shapes and continues the turn.
    pub fn deliver_host(
        &mut self,
        doc: &mut hd::Document,
        facts: &HostFacts,
        answer: Result<Value, String>,
    ) -> Step {
        let Some(Pending::Host(call, kind, _)) = self.reviewing.take() else {
            return Step::default();
        };
        let created = kind == "create_box";
        let row = match answer {
            // MEASURED ui.py `_ai_complete_box`: the receipt, a status line, and any
            // failure collapses to `box_not_created` with the exception's class name.
            Ok(output) if kind == "create_box" => {
                self.say(
                    "status",
                    format!(
                        "Created {}. Undo: AI Box.",
                        output["name"].as_str().unwrap_or("")
                    ),
                );
                json!({"call_id":call,"output":output,"is_error":false})
            }
            Err(_) if kind == "create_box" => {
                self.say("status", "Box not created");
                json!({"call_id":call,"is_error":true,
                    "output":{"code":"box_not_created","reason":"WorkflowUnavailable"}})
            }
            Ok(output) => json!({"call_id":call,"output":output,"is_error":false}),
            // MEASURED ai_assistant.py: framing failures collapse to one code.
            Err(_) if kind == "frame_objects" => json!({"call_id":call,
                "output":{"code":"view_framing_unavailable","framed":false},"is_error":true}),
            Err(code) => json!({"call_id":call,"output":{"code":code,"selected":false,
                "camera_changed":false,"document_mutated":false},"is_error":true}),
        };
        self.rows.push(row);
        let more = self.run_calls(doc, facts);
        Step {
            redraw: true,
            document: more || created,
        }
    }

    /// Cancels the turn in flight (the Python panel's Cancel: `invalidate("cancelled")`
    /// -> the workflow's `cancel` op). The worker's late reply is dropped unread.
    pub fn cancel(&mut self) -> Result<(), String> {
        if !self.busy() {
            return Err("nothing to cancel".into());
        }
        if std::mem::take(&mut self.waiting) {
            self.calls.clear();
            self.rows.clear();
        }
        self.worker = None;
        self.ready = None;
        let r = rpc(self.handle, &json!({"op":"cancel"}));
        self.status = "idle";
        self.say("status", "Cancelled");
        r.map(|_| ())
    }

    /// Whether a turn is in flight (for the host's frame pacing).
    pub fn busy(&self) -> bool {
        self.worker.is_some() || self.waiting
    }

    /// The person allowed or declined sharing the view (MEASURED ui.py
    /// `_ai_decide_visual`): a changed document shares nothing and stops the turn.
    fn decide_visual(
        &mut self,
        doc: &mut hd::Document,
        facts: &HostFacts,
        call: String,
        context: Value,
        allow: bool,
    ) -> Step {
        let redraw = Step {
            redraw: true,
            document: false,
        };
        if self.auto.modeling_context(doc, facts) != context {
            self.fail("document_changed_during_visual_review");
            return redraw;
        }
        let token = self.token.clone().unwrap_or(Value::Null);
        if let Err(code) = rpc(
            self.handle,
            &json!({"op":"decide_visual","token":token,"binding":self.binding(),
                "call_id":call,"allow":allow}),
        ) {
            self.fail(&code);
            return redraw;
        }
        if allow {
            self.reviewing = Some(Pending::Capture(call, context));
            self.status = "sending";
            return redraw;
        }
        // Declined: the session answers the call itself (viewport_sharing_declined).
        self.say(
            "status",
            "No viewport image shared; continuing geometric inspection.",
        );
        self.calls.push(Call { id: call });
        let more = self.run_calls(doc, facts);
        Step {
            redraw: true,
            document: more,
        }
    }

    /// The App's rendering of the active view for an allowed capture (Err: it could not
    /// render one). Ok must be the bounded `viewport_image` ([`viewport_image`]).
    pub fn deliver_capture(
        &mut self,
        doc: &mut hd::Document,
        facts: &HostFacts,
        image: Result<Value, String>,
    ) -> Step {
        let Some(Pending::Capture(call, context)) = self.reviewing.take() else {
            return Step::default();
        };
        let redraw = Step {
            redraw: true,
            document: false,
        };
        if self.auto.modeling_context(doc, facts) != context {
            self.fail("visual_capture_stopped");
            return redraw;
        }
        let token = self.token.clone().unwrap_or(Value::Null);
        let plan = rpc(
            self.handle,
            &json!({"op":"resolve_call","token":token,"binding":self.binding(),"call_id":call}),
        );
        if !matches!(&plan, Ok(p) if p["kind"] == "viewport_capture" && p["allowed"] == true) {
            self.fail("visual_capture_stopped");
            return redraw;
        }
        let row = match image {
            Ok(output) => json!({"call_id":call,"output":output,"is_error":false}),
            Err(_) => json!({"call_id":call,
                "output":{"code":"viewport_capture_unavailable","available":false},
                "is_error":true}),
        };
        self.say(
            "status",
            if row["is_error"] == true {
                "No viewport image shared; continuing geometric inspection."
            } else {
                "Shared a small active-viewport image."
            },
        );
        self.rows.push(row);
        self.status = "idle";
        let more = self.run_calls(doc, facts);
        Step {
            redraw: true,
            document: more,
        }
    }

    /// MEASURED ai_assistant.py read_tool_result: the document's units go with the
    /// session's own parameter resolution.
    fn clarified(
        &mut self,
        doc: &mut hd::Document,
        facts: &HostFacts,
        token: &Value,
        call: &str,
        kind: &str,
    ) -> Value {
        let units = match self.auto.execute(doc, facts, "narwhal.workspace", b"{}") {
            Outcome::Result(b) => serde_json::from_slice::<Value>(&b).ok().and_then(|w| {
                w.get("unit_system")
                    .or(w.get("units"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            }),
            _ => None,
        };
        match rpc(
            self.handle,
            &json!({"op":kind,"token":token,"binding":self.binding(),"call_id":call,
                "document_units":units}),
        ) {
            Ok(v) => json!({"call_id":call,"output":v,"is_error":false}),
            Err(code) => json!({"call_id":call,"output":{"code":code,"resolved":false,
                "batch":null,"authority_carried":false},"is_error":true}),
        }
    }

    /// A circle proposal is shown and retired, never executed (MEASURED ui.py
    /// `_ai_read_results`: no approval authority exists for it).
    fn retire_proposal(&mut self, token: &Value, call: &str) -> Value {
        let staged = rpc(
            self.handle,
            &json!({"op":"propose_circle","token":token,"binding":self.binding(),
                "call_id":call,"expected":null}),
        );
        match staged {
            Ok(p) => {
                self.say(
                    "status",
                    format!(
                        "Proposal only, not executed: {}. Circle execution is not implemented yet.",
                        p["proposal"]["action"]
                    ),
                );
                let _ = rpc(
                    self.handle,
                    &json!({"op":"review_proposal","binding":self.binding(),
                        "proposal":p["proposal"],"current":null,"accepted":false}),
                );
            }
            Err(code) => self.say("status", format!("Proposal refused: {code}")),
        }
        json!({"call_id":call,"is_error":true,
            "output":{"code":"proposal_only_dispatch_disabled","dispatch_enabled":false}})
    }

    /// The box gate's document context (MEASURED ai_box.context): the session, the
    /// current layer and its availability, units, tolerance, idle and Undo state. The
    /// App rechecks it right before it creates an approved box.
    pub fn box_context(&self, doc: &hd::Document, facts: &HostFacts) -> Value {
        let m = self.auto.modeling_context(doc, facts);
        json!({"document_session":self.document,
            "layer_id":doc.current_layer().to_uuid_string(),"units":m["units"],
            "tolerance":m["tolerance"],"layer_available":m["layer_available"],
            "command_idle":m["command_idle"],"undo_ready":m["undo_ready"]})
    }

    /// A box proposal is staged in the session and shown on an approval card (MEASURED
    /// ui.py `_ai_read_results` + `NARWHAL_OT_ai_box_approval`); NOTHING is created until
    /// the person approves it ([`Assistant::decide`]). `None` = waiting for the person.
    fn stage_box(
        &mut self,
        doc: &hd::Document,
        facts: &HostFacts,
        token: &Value,
        call: &str,
    ) -> Option<Value> {
        let refuse =
            |code: &str| Some(json!({"call_id":call,"is_error":true,"output":{"code":code}}));
        if self.box_calls > 1 {
            return refuse("one_box_per_approval_request");
        }
        let context = self.box_context(doc, facts);
        match rpc(
            self.handle,
            &json!({"op":"propose_box","token":token,"binding":self.binding(),
                "call_id":call,"context":context}),
        ) {
            Ok(p) if p["proposal"].is_object() => {
                self.reviewing = Some(Pending::Box(call.to_string(), p["proposal"].clone()));
                self.status = "review";
                self.say("status", "Waiting for your approval of the box");
                None
            }
            // MEASURED: any staging failure answers one code.
            _ => refuse("box_context_unavailable"),
        }
    }

    /// The person's answer on the box card (MEASURED ui.py `_ai_complete_box`): the
    /// session spends the proposal; an approved box is created by the App (it owns the
    /// command history, object names and Undo) through [`Assistant::host_request`].
    fn decide_box(
        &mut self,
        doc: &mut hd::Document,
        facts: &HostFacts,
        call: String,
        proposal: Value,
        accepted: bool,
    ) -> Step {
        let current = self.box_context(doc, facts);
        let decided = rpc(
            self.handle,
            &json!({"op":"decide_box","binding":self.binding(),"proposal":proposal,
                "current":current,"accepted":accepted}),
        );
        match decided {
            Ok(d) if d["status"] == "approved_box" => {
                self.reviewing = Some(Pending::Host(call, "create_box", d));
                self.status = "idle";
                return Step {
                    redraw: true,
                    document: false,
                };
            }
            Ok(_) => {
                self.say("status", "Box declined");
                self.rows
                    .push(json!({"call_id":call,"is_error":true,"output":{"code":"box_rejected"}}));
            }
            Err(_) => {
                // MEASURED: fail closed with the exception's class name, no details.
                self.say("status", "Box not created");
                self.rows.push(json!({"call_id":call,"is_error":true,
                    "output":{"code":"box_not_created","reason":"WorkflowUnavailable"}}));
            }
        }
        self.status = "idle";
        let more = self.run_calls(doc, facts);
        Step {
            redraw: true,
            document: more,
        }
    }

    /// An export to a NEW local file the person picks (MEASURED ai_modeling.py
    /// `export_with_local_destination`): the session grants one attempt and writes its
    /// receipt; the provider never supplies or receives a path. STEP is written from the
    /// exact masters; a 3dm of the selected objects as `_export_3dm` writes it
    /// (`crate::ai_export`).
    fn export(
        &mut self,
        doc: &mut hd::Document,
        facts: &HostFacts,
        token: &Value,
        call: &str,
    ) -> Value {
        let binding = self.binding();
        let authority = match rpc(
            self.handle,
            &json!({"op":"consume_export","token":token,"binding":binding,"call_id":call}),
        ) {
            Ok(v) => v,
            Err(code) => {
                return json!({"call_id":call,"output":{"code":code},"is_error":true});
            }
        };
        if authority.get("result").is_some() {
            return authority["result"].clone();
        }
        let request = &authority["request"];
        let ids: Option<Vec<hd::Id>> = request["object_ids"].as_array().map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().and_then(hd::Id::parse_uuid))
                .filter(|id| doc.object(*id).is_some())
                .collect()
        });
        let wanted = request["object_ids"].as_array().map_or(0, Vec::len);
        let expected = self.auto.modeling_context(doc, facts);
        let (outcome, size) = match ids {
            Some(ids) if ids.len() == wanted && wanted > 0 => {
                let format = crate::ai_export::Format::of_request(&request["format"]);
                self.say(
                    "status",
                    "Export requires a local NEW destination. Existing files will not \
                         be overwritten; Cancel skips export.",
                );
                let pick = match self.export_picker.as_mut() {
                    Some(p) => p(format.extension()),
                    None => Pick::Unavailable,
                };
                if self.auto.modeling_context(doc, facts) != expected {
                    ("stale_context", 0)
                } else {
                    match pick {
                        Pick::Cancelled => ("declined", 0),
                        Pick::Unavailable => ("unavailable", 0),
                        Pick::Path(path) => crate::ai_export::write_new(doc, &ids, &path, format),
                    }
                }
            }
            _ => ("failed", 0),
        };
        let done = rpc(
            self.handle,
            &json!({"op":"finish_export","token":token,"binding":binding,"call_id":call,
                "outcome":outcome,"file_bytes":size}),
        );
        match done {
            Ok(v) => {
                let r = v["result"].clone();
                self.say(
                    "status",
                    if r["is_error"] == false {
                        "Export completed.".to_string()
                    } else {
                        format!("Export not completed: {outcome}")
                    },
                );
                r
            }
            Err(code) => json!({"call_id":call,"output":{"code":code},"is_error":true}),
        }
    }
}

/// A rendered view (RGBA8 rows, top first) as the bounded `viewport_image` the session
/// accepts: a JPEG at quality 30 no larger than 320 px, then 240, then 160, whichever
/// first fits 9216 bytes (MEASURED ai_modeling.py `capture_view`).
pub fn viewport_image(w: u32, h: u32, rgba: &[u8]) -> Result<Value, String> {
    use base64::Engine;
    if w == 0 || h == 0 || rgba.len() < (w as usize) * (h as usize) * 4 {
        return Err("viewport_capture_unavailable".into());
    }
    for limit in [320u32, 240, 160] {
        let f = (limit as f64 / w.max(h) as f64).min(1.0);
        let (dw, dh) = (
            ((w as f64 * f) as u32).max(1),
            ((h as f64 * f) as u32).max(1),
        );
        let mut rgb = Vec::with_capacity((dw * dh * 3) as usize);
        for y in 0..dh {
            let sy = ((y as u64 * h as u64) / dh as u64) as usize;
            for x in 0..dw {
                let sx = ((x as u64 * w as u64) / dw as u64) as usize;
                let i = (sy * w as usize + sx) * 4;
                rgb.extend_from_slice(&rgba[i..i + 3]);
            }
        }
        let mut jpg = Vec::new();
        jpeg_encoder::Encoder::new(&mut jpg, 30)
            .encode(&rgb, dw as u16, dh as u16, jpeg_encoder::ColorType::Rgb)
            .map_err(|e| e.to_string())?;
        if jpg.len() <= 9216 {
            return Ok(json!({"kind":"viewport_image","mime_type":"image/jpeg",
                "data":base64::engine::general_purpose::STANDARD.encode(&jpg),
                "width":dw,"height":dh,"scope":"active_viewport_only",
                "geometry_validity_verified":false}));
        }
    }
    Err("viewport_image_budget".into())
}

impl Drop for Assistant {
    fn drop(&mut self) {
        let _ = rpc(self.handle, &json!({"op":"close"}));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Scripted provider answers in OpenAI Chat Completions wire format; no network.
    pub struct Fake(pub Mutex<Vec<String>>, pub Mutex<Vec<Value>>);
    impl Transport for Fake {
        fn send(&self, _: u64, ready: &Value, _: Option<String>) -> Value {
            self.1.lock().unwrap().push(ready["body"].clone());
            match self.0.lock().unwrap().pop() {
                Some(raw) => json!({ "raw": raw }),
                None => json!({"failure":"transport_failed"}),
            }
        }
    }

    pub fn wire(text: &str, calls: &[(&str, &str, Value)]) -> String {
        let calls: Vec<Value> = calls
            .iter()
            .map(|(id, name, args)| {
                json!({"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}})
            })
            .collect();
        let message = if calls.is_empty() {
            json!({"role":"assistant","content":text})
        } else {
            json!({"role":"assistant","content":text,"tool_calls":calls})
        };
        json!({"choices":[{"finish_reason":if calls.is_empty(){"stop"}else{"tool_calls"},
            "message":message}]})
        .to_string()
    }

    fn settle(a: &mut Assistant, doc: &mut hd::Document, facts: &HostFacts) -> Step {
        // Wait for the worker to go idle by wall-clock deadline, not a fixed poll count:
        // a STEP export through OCCT can take over a second on a loaded machine, and a
        // fixed 500 x 2 ms budget then returned before the continuation was sent.
        let mut all = Step::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        while std::time::Instant::now() < deadline {
            let s = a.poll(doc, facts);
            all.redraw |= s.redraw;
            all.document |= s.document;
            if !a.busy() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        all
    }

    /// A read runs through the MCP read tool; a modeling batch changes nothing until it
    /// is approved, then lands as ONE Undo record; the model's final answer is shown.
    #[test]
    fn tool_calls_go_through_the_automation_tools_with_consent() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let facts = HostFacts {
            ui_ready: true,
            current_layer: Some(doc.current_layer()),
            ..Default::default()
        };
        let batch = json!({"label":"Box","steps":[{"id":"b","name":"Box","publish":true,
            "replace":null,"action":{"op":"box","origin":[0,0,0],"size":[2,3,4]}}]});
        // Popped from the end: the tool-call reply first, then the final answer.
        let fake = Arc::new(Fake(
            Mutex::new(vec![
                wire("Made a 2 x 3 x 4 box.", &[]),
                wire(
                    "Checking, then building.",
                    &[
                        ("read1", "narwhal_document_summary", json!({})),
                        ("model1", "narwhal_model", batch),
                    ],
                ),
            ]),
            Mutex::new(Vec::new()),
        ));
        let config = AiConfig {
            model: "fixture".into(),
            include_selection: true,
            ..Default::default()
        };
        let mut a = Assistant::new(
            config,
            "0000000000000000000000000000ai01",
            "0.37-test",
            fake.clone(),
            Box::new(crate::automation::HostSolids),
        )
        .unwrap();
        a.ask(Some("make a box")).unwrap();
        settle(&mut a, &mut doc, &facts);
        assert_eq!(a.status, "review", "{:?}", a.lines);
        assert!(
            a.review_text().unwrap().contains("Box"),
            "{:?}",
            a.review_text()
        );
        assert_eq!(doc.object_ids().len(), 0, "nothing before approval");
        let undos = doc.undo_count();
        let s = a.decide(&mut doc, &facts, true);
        assert!(s.document);
        assert_eq!(doc.object_ids().len(), 1);
        assert_eq!(doc.undo_count(), undos + 1, "one Undo record");
        settle(&mut a, &mut doc, &facts);
        let text: Vec<_> = a.lines.iter().map(|l| (l.role, l.text.as_str())).collect();
        assert!(text.contains(&("user", "make a box")), "{text:?}");
        assert!(
            text.contains(&("assistant", "Made a 2 x 3 x 4 box.")),
            "{text:?}"
        );
        // The read's result reached the model in the continuation request.
        let bodies = fake.1.lock().unwrap();
        assert_eq!(bodies.len(), 2);
        let second = bodies[1].to_string();
        assert!(second.contains("object_count"), "the read result: {second}");
    }

    fn box_batch(x: f64) -> Value {
        json!({"label":"Box","steps":[{"id":"b","name":"Box","publish":true,"replace":null,
            "action":{"op":"box","origin":[x,0,0],"size":[2,3,4]}}]})
    }

    /// #1262 in app: a wait leaves the frames running, and what the person does ends it.
    #[test]
    fn the_model_waits_for_the_person() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let mut facts = facts_for(&doc);
        let wait = json!({"revision":0,"timeout_ms":4000});
        let (mut a, fake) = asked(
            "0000000000000000000000000000ai62",
            vec![
                wire("You started a line.", &[]),
                wire(
                    "",
                    &[
                        ("w", "narwhal_events_wait", wait.clone()),
                        ("u", "narwhal_workspace", json!({})),
                    ],
                ),
            ],
        );
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !a.waiting && std::time::Instant::now() < until {
            a.poll(&mut doc, &facts);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        for _ in 0..5 {
            assert!(!a.poll(&mut doc, &facts).redraw);
            assert!(a.waiting && a.busy() && a.worker.is_none());
        }
        assert_eq!(a.ask(Some("more")).unwrap_err(), "the assistant is busy");
        facts.active_command = Some("Line".into());
        assert!(a.poll(&mut doc, &facts).redraw);
        assert!(!a.waiting);
        settle(&mut a, &mut doc, &facts);
        let told = fake.1.lock().unwrap()[1].to_string();
        assert!(told.contains("command_started"), "{told}");
        assert!(told.contains("Millimeters"), "the call after it: {told}");
        assert_eq!(a.lines.last().unwrap().text, "You started a line.");

        // Cancel ends a wait, and nothing of it is left for the next question.
        let (mut a, _) = asked(
            "0000000000000000000000000000ai63",
            vec![wire("", &[("w", "narwhal_events_wait", wait)])],
        );
        while !a.waiting && std::time::Instant::now() < until {
            a.poll(&mut doc, &facts);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(a.waiting);
        a.cancel().unwrap();
        assert!(!a.busy() && a.calls.is_empty() && a.rows.is_empty());
        assert!(a.cancel().is_err());
    }

    /// #1258 in app: the model reads the history and returns to a step in one approved call.
    #[test]
    fn the_model_reads_the_history_and_returns_to_a_step() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let facts = facts_for(&doc);
        let first = doc.edit_state() + 1;
        let back = json!({"label":"Return","steps":[{"id":"r","name":"Return","publish":true,
            "replace":null,"action":{"op":"undo_to","step_id":first}}]});
        let (mut a, fake) = asked(
            "0000000000000000000000000000ai31",
            vec![
                wire("Back at the first box.", &[]),
                wire(
                    "",
                    &[
                        ("h", "narwhal_history", json!({})),
                        ("t", "narwhal_model", back),
                    ],
                ),
                wire("", &[("m3", "narwhal_model", box_batch(10.0))]),
                wire("", &[("m2", "narwhal_model", box_batch(5.0))]),
                wire("", &[("m1", "narwhal_model", box_batch(0.0))]),
            ],
        );
        for n in 1..=3 {
            settle(&mut a, &mut doc, &facts);
            assert_eq!(a.status, "review", "{:?}", a.lines);
            assert!(a.decide(&mut doc, &facts, true).document);
            assert_eq!(doc.object_ids().len(), n);
        }
        assert_eq!(doc.edit_state(), first + 2);
        settle(&mut a, &mut doc, &facts);
        assert_eq!(a.status, "review", "{:?}", a.lines);
        assert_eq!(doc.object_ids().len(), 3, "nothing before approval");
        let step = a.decide(&mut doc, &facts, true);
        assert!(step.document, "the return is shown");
        assert_eq!(doc.edit_state(), first);
        assert_eq!(doc.object_ids().len(), 1);
        assert!(
            a.lines
                .iter()
                .any(|l| format!("{l:?}").contains("Change approved and applied")),
            "{:?}",
            a.lines
        );
        settle(&mut a, &mut doc, &facts);
        let history = tool_result(&fake, "h")["output"].clone();
        assert_eq!(history["current_step_id"], json!(first + 2));
        let returned = tool_result(&fake, "t")["output"].clone();
        assert_eq!(returned["applied"], true, "{returned}");
        assert_eq!(returned["records"].as_array().unwrap().len(), 2);
    }

    /// A read too large for the session's budget is refused by name; the turn goes on.
    #[test]
    fn an_oversized_read_is_refused_and_the_turn_continues() {
        let (mut doc, id) = doc_with_box();
        let mut o = doc
            .object(hd::Id::parse_uuid(&id).unwrap())
            .unwrap()
            .clone();
        o.attributes
            .user_strings
            .push(("note".into(), "x".repeat(20_000)));
        let mut tx = doc.begin("note");
        tx.replace_object(o).unwrap();
        assert!(tx.commit());
        let facts = facts_for(&doc);
        let (mut a, fake) = asked(
            "0000000000000000000000000000ai32",
            vec![
                wire("Too much text.", &[]),
                wire(
                    "",
                    &[("o", "narwhal_object_attributes", json!({"object_ids":[id]}))],
                ),
            ],
        );
        settle(&mut a, &mut doc, &facts);
        assert_eq!(
            tool_result(&fake, "o")["output"]["code"],
            "result_too_large"
        );
        assert!(
            a.lines
                .iter()
                .any(|l| format!("{l:?}").contains("Too much text.")),
            "{:?}",
            a.lines
        );
    }

    /// Declining applies nothing and tells the model so.
    #[test]
    fn a_declined_batch_changes_nothing() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let facts = HostFacts {
            ui_ready: true,
            current_layer: Some(doc.current_layer()),
            ..Default::default()
        };
        let batch = json!({"label":"Box","steps":[{"id":"b","name":"Box","publish":true,
            "replace":null,"action":{"op":"box","origin":[0,0,0],"size":[1,1,1]}}]});
        let fake = Arc::new(Fake(
            Mutex::new(vec![
                wire("Understood.", &[]),
                wire("", &[("m", "narwhal_model", batch)]),
            ]),
            Mutex::new(Vec::new()),
        ));
        let mut a = Assistant::new(
            AiConfig {
                model: "fixture".into(),
                include_selection: true,
                ..Default::default()
            },
            "0000000000000000000000000000ai02",
            "0.37-test",
            fake.clone(),
            Box::new(crate::automation::HostSolids),
        )
        .unwrap();
        a.ask(Some("box")).unwrap();
        settle(&mut a, &mut doc, &facts);
        let undos = doc.undo_count();
        a.decide(&mut doc, &facts, false);
        assert_eq!(doc.object_ids().len(), 0);
        assert_eq!(doc.undo_count(), undos);
        settle(&mut a, &mut doc, &facts);
        let second = fake.1.lock().unwrap()[1].to_string();
        assert!(second.contains("modeling_rejected"), "{second}");
    }

    fn facts_for(doc: &hd::Document) -> HostFacts {
        HostFacts {
            ui_ready: true,
            current_layer: Some(doc.current_layer()),
            ..Default::default()
        }
    }

    /// An assistant whose provider answers `replies` (popped from the end) and the
    /// conversation's first question sent.
    fn asked(doc_id: &str, replies: Vec<String>) -> (Assistant, Arc<Fake>) {
        let fake = Arc::new(Fake(Mutex::new(replies), Mutex::new(Vec::new())));
        let mut a = Assistant::new(
            AiConfig {
                model: "fixture".into(),
                include_selection: true,
                ..Default::default()
            },
            doc_id,
            "0.37-test",
            fake.clone(),
            Box::new(crate::automation::HostSolids),
        )
        .unwrap();
        a.ask(Some("go")).unwrap();
        (a, fake)
    }

    /// The result row the model got for `call` in the continuation request.
    fn answer(fake: &Fake, call: &str) -> String {
        let bodies = fake.1.lock().unwrap();
        assert!(bodies.len() >= 2, "no continuation was sent");
        let body = bodies[1].to_string();
        let at = body.find(call).unwrap_or(0);
        body[at..].chars().take(400).collect()
    }

    /// A document with one exact 1 x 1 x 1 box (approved through the assistant).
    fn doc_with_box() -> (hd::Document, String) {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let facts = facts_for(&doc);
        let batch = json!({"label":"Box","steps":[{"id":"b","name":"Box","publish":true,
            "replace":null,"action":{"op":"box","origin":[0,0,0],"size":[1,1,1]}}]});
        let (mut a, _) = asked(
            "0000000000000000000000000000ab00",
            vec![wire("ok", &[]), wire("", &[("m", "narwhal_model", batch)])],
        );
        settle(&mut a, &mut doc, &facts);
        a.decide(&mut doc, &facts, true);
        settle(&mut a, &mut doc, &facts);
        let id = doc.object_ids()[0];
        let uuid = id.to_uuid_string();
        (doc, uuid)
    }

    /// A viewport image is shared only after the person allows it, once; declining
    /// shares nothing and tells the model so.
    #[test]
    fn a_viewport_image_needs_the_persons_consent() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let facts = facts_for(&doc);
        let (mut a, fake) = asked(
            "0000000000000000000000000000ai04",
            vec![
                wire("I see it.", &[]),
                wire("", &[("cap", "narwhal_capture_view", json!({}))]),
            ],
        );
        settle(&mut a, &mut doc, &facts);
        assert_eq!(a.status, "review");
        assert!(a
            .review_text()
            .unwrap()
            .contains("Share active viewport image"));
        assert!(!a.wants_capture(), "nothing rendered before consent");
        assert_eq!(
            fake.1.lock().unwrap().len(),
            1,
            "nothing sent before consent"
        );
        a.decide(&mut doc, &facts, true);
        assert!(a.wants_capture());
        assert!(a.review_text().is_none());
        let mut rgba = Vec::new();
        for y in 0..300u32 {
            for x in 0..400u32 {
                rgba.extend([(x * 255 / 400) as u8, (y * 255 / 300) as u8, 200, 255]);
            }
        }
        let image = viewport_image(400, 300, &rgba).unwrap();
        assert_eq!(
            (image["width"].as_u64(), image["height"].as_u64()),
            (Some(320), Some(240))
        );
        a.deliver_capture(&mut doc, &facts, Ok(image));
        assert!(!a.wants_capture());
        settle(&mut a, &mut doc, &facts);
        let second = fake.1.lock().unwrap()[1].to_string();
        assert!(second.contains("data:image/jpeg;base64,/9j/"), "{second}");

        // Declined: no image, and the model is told.
        let (mut a, fake) = asked(
            "0000000000000000000000000000ai05",
            vec![
                wire("Fine.", &[]),
                wire("", &[("cap", "narwhal_capture_view", json!({}))]),
            ],
        );
        settle(&mut a, &mut doc, &facts);
        a.decide(&mut doc, &facts, false);
        assert!(!a.wants_capture());
        settle(&mut a, &mut doc, &facts);
        let second = fake.1.lock().unwrap()[1].to_string();
        assert!(second.contains("viewport_sharing_declined"), "{second}");
        assert!(!second.contains("data:image/jpeg"), "{second}");
    }

    /// A 3dm export of the selected objects (MEASURED ai_modeling.py `.3dm` branch, the
    /// app's `_export_3dm`): asked with the 3dm extension, written only to a NEW file,
    /// and reopening it gives the same exact geometry, name and layer.
    #[test]
    fn a_3dm_export_reopens_with_the_same_exact_geometry() {
        let (mut doc, uuid) = doc_with_box();
        let id = doc.object_ids()[0];
        let dir = std::env::temp_dir().join(format!("nw-ai-export3dm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let args = json!({"object_ids":[uuid],"format":"three_dm"});
        let path = dir.join("part.3dm");
        let run = |doc: &mut hd::Document, pick: Pick, n: u8| {
            let facts = facts_for(doc);
            let (mut a, fake) = asked(
                &format!("0000000000000000000000000000ad0{n}"),
                vec![
                    wire("ok", &[]),
                    wire("", &[("ex", "narwhal_export", args.clone())]),
                ],
            );
            let mut once = Some(pick);
            a.set_export_picker(Box::new(move |ext| {
                assert_eq!(ext, "3dm");
                once.take().unwrap_or(Pick::Cancelled)
            }));
            settle(&mut a, doc, &facts);
            answer(&fake, "\"ex\"")
        };
        let row = run(&mut doc, Pick::Path(path.clone()), 1);
        assert!(row.contains("exported"), "{row}");
        let bytes = std::fs::read(&path).unwrap();
        let back = hd::Document::open_3dm(&path).unwrap();
        let ids: Vec<hd::Id> = back.objects().map(|o| o.id).collect();
        assert_eq!(ids, [id], "only the selection");
        let (a, b) = (doc.object(id).unwrap(), back.object(id).unwrap());
        assert_eq!(a.geometry.class, b.geometry.class);
        assert_eq!(a.attributes.name, b.attributes.name);
        assert_eq!(a.attributes.layer, b.attributes.layer);
        let (ma, mb) = (
            doc.exact_master(id).unwrap(),
            back.exact_master(id).unwrap(),
        );
        assert_eq!(ma.summary["face_types"], mb.summary["face_types"]);
        assert_eq!(ma.summary["airtight"], mb.summary["airtight"]);
        let va = ma.summary["volume"].as_f64().unwrap();
        let vb = mb.summary["volume"].as_f64().unwrap();
        assert!(
            (va - 1.0).abs() < 1e-9 && (va - vb).abs() < 1e-12,
            "{va} {vb}"
        );
        let row = run(&mut doc, Pick::Path(path.clone()), 2);
        assert!(row.contains("existing_destination"), "{row}");
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "never replaced");
        let wrong = dir.join("part.step");
        let row = run(&mut doc, Pick::Path(wrong.clone()), 3);
        assert!(row.contains("failed") && !wrong.exists(), "{row}");
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "no staging left behind: {names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An export writes only to a NEW file the person picks; cancelling declines it and
    /// an existing file is never replaced.
    #[test]
    fn an_export_goes_only_to_a_new_file_the_person_picks() {
        let (mut doc, uuid) = doc_with_box();
        let dir = std::env::temp_dir().join(format!("nw-ai-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let args = json!({"object_ids":[uuid],"format":"step"});
        fn run(doc: &mut hd::Document, args: &Value, pick: Pick, n: u8) -> String {
            let facts = facts_for(doc);
            let (mut a, fake) = asked(
                &format!("0000000000000000000000000000ae0{n}"),
                vec![
                    wire("ok", &[]),
                    wire("", &[("ex", "narwhal_export", args.clone())]),
                ],
            );
            let mut once = Some(pick);
            a.set_export_picker(Box::new(move |ext| {
                assert_eq!(ext, "step");
                once.take().unwrap_or(Pick::Cancelled)
            }));
            settle(&mut a, doc, &facts);
            answer(&fake, "\"ex\"")
        }
        let path = dir.join("part.step");
        let row = run(&mut doc, &args, Pick::Path(path.clone()), 1);
        assert!(row.contains("exported"), "{row}");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("ISO-10303-21"), "a STEP file");
        let row = run(&mut doc, &args, Pick::Path(path.clone()), 2);
        assert!(row.contains("existing_destination"), "{row}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            text,
            "never replaced"
        );
        let row = run(&mut doc, &args, Pick::Cancelled, 3);
        assert!(row.contains("declined"), "{row}");
        let row = run(&mut doc, &args, Pick::Unavailable, 4);
        assert!(row.contains("unavailable"), "{row}");
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "no staging left behind: {names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A circle proposal is shown and retired, never executed.
    #[test]
    fn a_circle_proposal_is_never_executed() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let facts = facts_for(&doc);
        let (mut a, fake) = asked(
            "0000000000000000000000000000ai06",
            vec![
                wire("ok", &[]),
                wire(
                    "",
                    &[(
                        "c",
                        "narwhal_propose_circle",
                        json!({"center":[2,3,4],"radius":7}),
                    )],
                ),
            ],
        );
        let undos = doc.undo_count();
        settle(&mut a, &mut doc, &facts);
        assert_eq!(doc.object_ids().len(), 0);
        assert_eq!(doc.undo_count(), undos);
        let row = answer(&fake, "\"c\"");
        assert!(row.contains("proposal_only_dispatch_disabled"), "{row}");
        assert!(
            a.lines
                .iter()
                .any(|l| l.text.starts_with("Proposal only, not executed")),
            "{:?}",
            a.lines
        );
    }

    /// Without the exact kernel a revolved design is compiled by the session and staged
    /// like a batch: nothing changes, and a refusal reaches the model as the session's
    /// receipt.
    #[cfg(not(feature = "exact"))]
    #[test]
    fn a_revolved_design_is_refused_without_the_exact_kernel() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let facts = facts_for(&doc);
        let design = json!({"degree":3,
            "controls":[[[1,0],1],[[1.5,0.7],1],[[1.5,1.3],1],[[1,2],1]],
            "knots":[0,0,0,1,1,1],
            "axis_start":[0,0,0],"axis_end":[0,0,1],"start_degrees":0,"end_degrees":360,
            "solid":false});
        let (mut a, fake) = asked(
            "0000000000000000000000000000ai07",
            vec![
                wire("ok", &[]),
                wire("", &[("r", "narwhal_revolved_profile_design", design)]),
            ],
        );
        let undos = doc.undo_count();
        settle(&mut a, &mut doc, &facts);
        assert_eq!(doc.object_ids().len(), 0);
        assert_eq!(doc.undo_count(), undos);
        // The default build cannot revolve exactly: it says so by name, and the model gets
        // the session's own receipt (anything else ends the turn).
        assert!(
            a.lines
                .iter()
                .any(|l| l.text.starts_with("Change not staged: native_")),
            "{:?}",
            a.lines
        );
        let row = answer(&fake, "\"r\"");
        assert!(row.contains("modeling_rejected"), "{row}");
        assert!(
            a.lines
                .iter()
                .any(|l| l.role == "assistant" && l.text == "ok"),
            "the turn continued: {:?}",
            a.lines
        );
    }

    /// A revolved design is compiled by the session and staged like a batch: it waits on
    /// the approval card (the native host revolves exactly now) and nothing changes yet.
    #[cfg(feature = "exact")]
    #[test]
    fn a_revolved_design_is_staged_like_a_batch() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let facts = facts_for(&doc);
        let design = json!({"degree":3,
            "controls":[[[1,0],1],[[1.5,0.7],1],[[1.5,1.3],1],[[1,2],1]],
            "knots":[0,0,0,1,1,1],
            "axis_start":[0,0,0],"axis_end":[0,0,1],"start_degrees":0,"end_degrees":360,
            "solid":false});
        let (mut a, _fake) = asked(
            "0000000000000000000000000000ai07",
            vec![
                wire("ok", &[]),
                wire("", &[("r", "narwhal_revolved_profile_design", design)]),
            ],
        );
        let undos = doc.undo_count();
        settle(&mut a, &mut doc, &facts);
        assert_eq!(doc.object_ids().len(), 0);
        assert_eq!(doc.undo_count(), undos);
        assert!(
            a.lines
                .iter()
                .any(|l| l.text == "Waiting for your approval of the change"),
            "{:?}",
            a.lines
        );
        assert!(
            a.auto.pending_review().is_some(),
            "staged for the person to decide"
        );
    }

    /// A box proposal waits on its own approval card and creates nothing until the person
    /// approves it; Decline spends it (`box_rejected`) and still creates nothing.
    #[test]
    fn a_box_proposal_waits_for_approval_and_decline_creates_nothing() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let facts = facts_for(&doc);
        let (mut a, fake) = asked(
            "0000000000000000000000000000b009",
            vec![
                wire("ok", &[]),
                wire(
                    "",
                    &[(
                        "bx",
                        "narwhal_create_box",
                        json!({"origin":[0,0,0.5],"size":[1,2,3]}),
                    )],
                ),
            ],
        );
        let undos = doc.undo_count();
        settle(&mut a, &mut doc, &facts);
        assert_eq!((doc.object_ids().len(), doc.undo_count()), (0, undos));
        assert_eq!(a.status, "review");
        assert_eq!(
            a.review_text().as_deref(),
            Some(
                "Create this box? One new world-aligned solid. Selected objects are not \
                 modified. Origin (world XYZ): 0, 0, 0.5. Size (X/Y/Z): 1 \u{d7} 2 \u{d7} 3 \
                 Millimeters. One Undo step: AI Box. Cancel creates nothing."
            )
        );
        assert!(a.host_request().is_none(), "nothing for the App yet");
        assert_eq!(fake.1.lock().unwrap().len(), 1, "the turn waits");
        let s = a.decide(&mut doc, &facts, false);
        assert!(!s.document);
        settle(&mut a, &mut doc, &facts);
        assert_eq!((doc.object_ids().len(), doc.undo_count()), (0, undos));
        let row = answer(&fake, "\"bx\"");
        assert!(row.contains("box_rejected"), "{row}");
    }

    /// Approve hands the session's approved arguments to the App (which creates the box);
    /// two boxes in one turn are refused by name, as the Blender host does.
    #[test]
    fn an_approved_box_goes_to_the_app_and_two_boxes_are_refused() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let facts = facts_for(&doc);
        let (mut a, _) = asked(
            "0000000000000000000000000000b00a",
            vec![
                wire("ok", &[]),
                wire(
                    "",
                    &[(
                        "bx",
                        "narwhal_create_box",
                        json!({"origin":[1,2,3],"size":[4,5,6]}),
                    )],
                ),
            ],
        );
        settle(&mut a, &mut doc, &facts);
        a.decide(&mut doc, &facts, true);
        let (kind, approved) = a.host_request().expect("the App creates it");
        assert_eq!(kind, "create_box");
        assert_eq!(approved["status"], "approved_box");
        assert_eq!(
            approved["arguments"],
            json!({"origin":[1.0,2.0,3.0],"size":[4.0,5.0,6.0]})
        );
        assert_eq!(approved["context"], a.box_context(&doc, &facts));
        assert_eq!(
            doc.object_ids().len(),
            0,
            "the Assistant itself creates nothing"
        );

        let (mut b, fake) = asked(
            "0000000000000000000000000000b00b",
            vec![
                wire("ok", &[]),
                wire(
                    "",
                    &[
                        (
                            "b1",
                            "narwhal_create_box",
                            json!({"origin":[0,0,0],"size":[1,1,1]}),
                        ),
                        (
                            "b2",
                            "narwhal_create_box",
                            json!({"origin":[2,0,0],"size":[1,1,1]}),
                        ),
                    ],
                ),
            ],
        );
        settle(&mut b, &mut doc, &facts);
        assert!(b.review_text().is_none(), "no card for a refused pair");
        let row = answer(&fake, "\"b1\"");
        assert!(row.contains("one_box_per_approval_request"), "{row}");
        let row = answer(&fake, "\"b2\"");
        assert!(row.contains("one_box_per_approval_request"), "{row}");
        assert_eq!(doc.object_ids().len(), 0);
    }

    #[test]
    fn python_g_format() {
        for (v, s) in [
            (0.0, "0"),
            (1.0, "1"),
            (0.5, "0.5"),
            (-2.25, "-2.25"),
            (1.0 / 3.0, "0.333333"),
            (123456.0, "123456"),
            (1234567.0, "1.23457e+06"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1e6, "1e+06"),
        ] {
            assert_eq!(g(v), s, "{v}");
        }
    }

    /// The session's own answers (a compiled rail-pipe design, a candidate diff) reach
    /// the model as they are; nothing changes in the document.
    #[test]
    fn session_answers_reach_the_model() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let facts = facts_for(&doc);
        let rail = json!({"rail":{"kind":"nurbs","degree":3,"points":[[0,0,0,1],[0,0,1,1],
            [2,0,1,1],[2,0,2,1]],"knots":[0,0,0,1,1,1],"closed":false},"radius":0.1,"cap":true});
        let box_batch = |h: f64| {
            json!({"label":"Box","steps":[{"id":"b","name":"Box","publish":true,"replace":null,
                "action":{"op":"box","origin":[0,0,0],"size":[1,1,h]}}]})
        };
        let diff = json!({"base":box_batch(1.0),"candidate":box_batch(2.0)});
        let (mut a, fake) = asked(
            "0000000000000000000000000000ai08",
            vec![
                wire("ok", &[]),
                wire(
                    "",
                    &[
                        ("p", "narwhal_rail_pipe_design", rail),
                        ("d", "narwhal_compare_candidates", diff),
                        (
                            "t",
                            "narwhal_parameter_answers",
                            json!({"template_id":"vase","template_revision":1,
                                "units":"Millimeters","answers":{}}),
                        ),
                    ],
                ),
            ],
        );
        settle(&mut a, &mut doc, &facts);
        assert_eq!(doc.object_ids().len(), 0);
        let tool = |id: &str| -> Value {
            let body = fake.1.lock().unwrap()[1].clone();
            let m = body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["role"] == "tool" && m["tool_call_id"] == id)
                .cloned()
                .unwrap();
            serde_json::from_str(m["content"].as_str().unwrap()).unwrap()
        };
        let (p, d, t) = (tool("p"), tool("d"), tool("t"));
        // The session itself judged the template (not refused as unported).
        assert_eq!(t["output"]["code"], "unknown_template", "{t}");
        assert_eq!(t["output"]["resolved"], false, "{t}");
        assert_eq!(p["is_error"], false, "{p}");
        assert_eq!(
            p["output"]["batch"]["steps"][1]["action"]["op"], "pipe",
            "{p}"
        );
        assert_eq!(d["is_error"], false, "{d}");
        assert_eq!(
            d["output"]["geometry_parameter_changes"],
            json!(["steps.b.action.size"]),
            "{d}"
        );
    }

    /// No model: refused before anything is sent.
    #[test]
    fn a_model_is_required() {
        let fake = Arc::new(Fake(Mutex::new(Vec::new()), Mutex::new(Vec::new())));
        let made = Assistant::new(
            AiConfig::default(),
            "0000000000000000000000000000ai03",
            "0.37-test",
            fake.clone(),
            Box::new(crate::automation::HostSolids),
        );
        assert!(made.is_err());
        assert!(fake.1.lock().unwrap().is_empty());
    }

    /// The tool result the model got for `call` (the continuation request's tool message).
    fn tool_result(fake: &Fake, call: &str) -> Value {
        let bodies = fake.1.lock().unwrap();
        let body = bodies.last().expect("a continuation was sent");
        let m = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "tool" && m["tool_call_id"] == call)
            .cloned()
            .unwrap_or_else(|| panic!("no result for {call}: {body}"));
        serde_json::from_str(m["content"].as_str().unwrap()).unwrap()
    }

    /// Adds exact objects (archives) to `doc` in one transaction; their ids as UUIDs.
    fn add(doc: &mut hd::Document, archives: &[std::sync::Arc<[u8]>]) -> Vec<String> {
        let layer = doc.current_layer();
        let objects: Vec<_> = archives
            .iter()
            .map(|a| doc.new_object(a.clone(), layer).unwrap())
            .collect();
        let mut t = doc.begin("fixture");
        let ids: Vec<String> = objects
            .into_iter()
            .map(|o| t.add_object(o).unwrap().to_uuid_string())
            .collect();
        assert!(t.commit());
        ids
    }

    fn cube(x: f64, size: f64) -> std::sync::Arc<[u8]> {
        let (a, b) = (x, x + size);
        hd::build::brep_box([
            [a, 0.0, 0.0],
            [b, 0.0, 0.0],
            [b, size, 0.0],
            [a, size, 0.0],
            [a, 0.0, size],
            [b, 0.0, size],
            [b, size, size],
            [a, size, size],
        ])
        .unwrap()
    }

    /// An exact rational circle of radius `r` in the XY plane at height `z`.
    fn circle(r: f64, z: f64) -> std::sync::Arc<[u8]> {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let pts = [
            (1.0, 0.0, 1.0),
            (1.0, 1.0, w),
            (0.0, 1.0, 1.0),
            (-1.0, 1.0, w),
            (-1.0, 0.0, 1.0),
            (-1.0, -1.0, w),
            (0.0, -1.0, 1.0),
            (1.0, -1.0, w),
            (1.0, 0.0, 1.0),
        ];
        let cv: Vec<f64> = pts
            .iter()
            .flat_map(|(x, y, wt)| [x * r * wt, y * r * wt, z * wt, *wt])
            .collect();
        let knots = [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
        hd::build::nurbs_curve(3, true, 3, 9, &cv, &knots).unwrap()
    }

    #[cfg(feature = "exact")]
    fn line(a: [f64; 3], b: [f64; 3]) -> std::sync::Arc<[u8]> {
        let cv: Vec<f64> = a.iter().chain(b.iter()).copied().collect();
        hd::build::nurbs_curve(3, false, 2, 2, &cv, &[0.0, 1.0]).unwrap()
    }

    /// Runs one turn of `calls` against `doc`; the results the model got.
    fn run(doc: &mut hd::Document, session: &str, calls: &[(&str, &str, Value)]) -> Arc<Fake> {
        let facts = facts_for(doc);
        let (mut a, fake) = asked(session, vec![wire("done", &[]), wire("", calls)]);
        settle(&mut a, doc, &facts);
        assert_eq!(a.status, "idle", "{:?}", a.lines);
        fake
    }

    /// #1260 acceptance 3, in app: a definition made from two exact solids keeps their
    /// geometry (same face types, moved by the base point only) and saves to .3dm.
    #[cfg(feature = "exact")]
    #[test]
    fn a_block_of_two_solids_keeps_exact_geometry_and_saves_to_3dm() {
        use crate::automation::HostSolids;
        use narwhal_host_automation::{Producer, Solid};
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let layer = doc.current_layer();
        let solids = [
            Solid::Box {
                origin: [10.0, 0.0, 0.0],
                size: [2.0, 3.0, 4.0],
            },
            Solid::Cylinder {
                center: [20.0, 5.0, 1.0],
                radius: 2.0,
                height: 6.0,
            },
        ];
        let made: Vec<_> = solids
            .into_iter()
            .map(|s| HostSolids.solid(&doc, s, layer).unwrap().object)
            .collect();
        let mut t = doc.begin("fixture");
        let ids: Vec<hd::Id> = made.into_iter().map(|o| t.add_object(o).unwrap()).collect();
        assert!(t.commit());
        let exact = |doc: &hd::Document, id: hd::Id| {
            let summary = &doc.object(id).unwrap().master.as_ref().unwrap().summary;
            let faces = summary["face_types"].clone();
            let bounds: Vec<f64> = serde_json::from_value(summary["bounds"].clone()).unwrap();
            let brep = hd::geometry_facts(&doc.geometry_archive(id).unwrap()).unwrap();
            (faces, bounds, brep.1, brep.2)
        };
        let before: Vec<_> = ids.iter().map(|id| exact(&doc, *id)).collect();
        assert_eq!(before[0].0, json!({"PLANE":6}));
        assert_eq!(before[1].0, json!({"CYLINDER":1,"PLANE":2}));

        let base = [1.0, 2.0, 3.0];
        let uuids: Vec<String> = ids.iter().map(hd::Id::to_uuid_string).collect();
        let batch = json!({"label":"Part","steps":[{"id":"k","name":"Part","publish":true,
            "replace":null,"action":{"op":"create_block","name":"Part","object_ids":uuids,
            "base_point":base}}]});
        let facts = facts_for(&doc);
        let undos = doc.undo_count();
        let (mut a, fake) = asked(
            "0000000000000000000000000000ab60",
            vec![
                wire("done", &[]),
                wire(
                    "",
                    &[
                        ("d", "narwhal_blocks", json!({"offset":0,"limit":8})),
                        (
                            "i",
                            "narwhal_block_instances",
                            json!({"offset":0,"limit":8}),
                        ),
                    ],
                ),
                wire("", &[("m", "narwhal_model", batch)]),
            ],
        );
        settle(&mut a, &mut doc, &facts);
        assert_eq!(a.status, "review", "{:?}", a.lines);
        assert_eq!(doc.blocks().len(), 0, "nothing before approval");
        assert!(a.decide(&mut doc, &facts, true).document, "{:?}", a.lines);
        assert_eq!(doc.undo_count(), undos + 1, "one Undo record");
        settle(&mut a, &mut doc, &facts);
        let definition = tool_result(&fake, "d")["output"]["definitions"][0].clone();
        assert_eq!(definition["name"], "Part", "{definition}");
        assert_eq!(definition["member_count"], 2);
        let instances = tool_result(&fake, "i")["output"]["instances"].clone();
        assert_eq!(
            instances[0]["transform"],
            json!([
                [1.0, 0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0, 2.0],
                [0.0, 0.0, 1.0, 3.0],
                [0.0, 0.0, 0.0, 1.0]
            ])
        );

        let check = |doc: &hd::Document| {
            for (id, (faces, bounds, count, solid)) in ids.iter().zip(&before) {
                assert_eq!(
                    doc.object(*id).unwrap().attributes.mode,
                    hd::MODE_BLOCK_MEMBER
                );
                let now = exact(doc, *id);
                assert_eq!((&now.0, now.2, now.3), (faces, *count, *solid));
                for k in 0..6 {
                    assert!(
                        (now.1[k] - (bounds[k] - base[k % 3])).abs() <= 1e-9,
                        "{:?} {bounds:?}",
                        now.1
                    );
                }
            }
        };
        check(&doc);
        let path = std::env::temp_dir().join(format!("nw-blocks-{}.3dm", std::process::id()));
        doc.save_3dm(&path).unwrap();
        let mut reopened = hd::Document::open_3dm(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(reopened.blocks().len(), 1);
        let lost = reopened.restore_masters(crate::exact::replay);
        assert!(lost.is_empty(), "{lost:?}");
        check(&reopened);
    }

    /// Distances and clearances are OCCT's exact shape-to-shape distance (MEASURED
    /// ai_modeling.py measure_objects / clearance_report), with their shapes and codes.
    #[cfg(feature = "exact")]
    #[test]
    fn measurements_are_exact_shape_distances() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let ids = add(
            &mut doc,
            &[
                cube(0.0, 1.0),
                cube(3.0, 1.0),
                line([0.0; 3], [1.0, 0.0, 0.0]),
            ],
        );
        let missing = "00000000-0000-0000-0000-0000000000aa";
        let fake = run(
            &mut doc,
            "0000000000000000000000000000ae01",
            &[
                (
                    "m",
                    "narwhal_measure",
                    json!({"left":ids[0],"right":ids[1]}),
                ),
                (
                    "c",
                    "narwhal_measure",
                    json!({"left":ids[0],"right":ids[2]}),
                ),
                (
                    "n",
                    "narwhal_measure",
                    json!({"left":ids[0],"right":missing}),
                ),
                (
                    "r",
                    "narwhal_clearance_report",
                    json!({"pairs":[{"left":ids[0],"right":ids[1]}],"threshold":2.5}),
                ),
            ],
        );
        let m = tool_result(&fake, "m");
        assert_eq!(m["is_error"], false, "{m}");
        let d = m["output"]["distance"].as_f64().unwrap();
        assert!((d - 2.0).abs() < 1e-9, "{m}");
        assert_eq!(m["output"]["method"], "occt_exact_shape_distance");
        assert_eq!(m["output"]["within_tolerance"], false);
        assert_eq!(m["output"]["units"], "Millimeters", "{m}");
        let c = tool_result(&fake, "c");
        assert_eq!(c["output"]["code"], "exact_shape_required", "{c}");
        assert_eq!(c["is_error"], true);
        let n = tool_result(&fake, "n");
        assert_eq!(n["output"]["code"], "object_not_found", "{n}");
        let r = tool_result(&fake, "r");
        assert_eq!(r["is_error"], false, "{r}");
        let row = &r["output"]["pairs"][0];
        assert!(
            (row["distance"].as_f64().unwrap() - 2.0).abs() < 1e-9,
            "{r}"
        );
        assert_eq!(row["violation"], true, "2.0 is inside 2.5: {r}");
    }

    /// Curve samples are exact openNURBS evaluations; a comparison measures each curve's
    /// points to the other's exact wire.
    #[cfg(feature = "exact")]
    #[test]
    fn curve_reads_evaluate_the_exact_curve() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let ids = add(
            &mut doc,
            &[
                circle(2.0, 0.0),
                line([0.0; 3], [4.0, 0.0, 0.0]),
                line([0.0, 0.0, 1.5], [4.0, 0.0, 1.5]),
                cube(0.0, 1.0),
            ],
        );
        let fake = run(
            &mut doc,
            "0000000000000000000000000000ae02",
            &[
                (
                    "s",
                    "narwhal_curve_samples",
                    json!({"object_id":ids[0],"sample_count":9,"from_fraction":0.0,"to_fraction":1.0}),
                ),
                (
                    "k",
                    "narwhal_compare_curves",
                    json!({"left":ids[1],"right":ids[2],"sample_count":8}),
                ),
                (
                    "x",
                    "narwhal_curve_samples",
                    json!({"object_id":ids[3],"sample_count":8,"from_fraction":0.0,"to_fraction":1.0}),
                ),
            ],
        );
        let s = tool_result(&fake, "s");
        assert_eq!(s["is_error"], false, "{s}");
        let o = &s["output"];
        assert_eq!(o["degree"], 2);
        assert_eq!(o["closed"], true, "{o}");
        assert_eq!(o["planar"], true, "{o}");
        assert_eq!(o["control_point_count"], 9);
        for row in o["samples"].as_array().unwrap() {
            let p: Vec<f64> = serde_json::from_value(row[1].clone()).unwrap();
            let t: Vec<f64> = serde_json::from_value(row[2].clone()).unwrap();
            let r = (p[0] * p[0] + p[1] * p[1]).sqrt();
            assert!((r - 2.0).abs() < 1e-12, "on the exact circle: {row}");
            assert!((p[0] * t[0] + p[1] * t[1]).abs() < 1e-9, "tangent: {row}");
            let k = row[3].as_f64().unwrap();
            assert!((k - 0.5).abs() < 1e-9, "curvature 1/r: {row}");
        }
        let k = tool_result(&fake, "k");
        assert_eq!(k["is_error"], false, "{k}");
        assert_eq!(k["output"]["control_point_counts"], json!([2, 2]), "{k}");
        assert!(k.to_string().contains("1.5"), "the exact 1.5 offset: {k}");
        let x = tool_result(&fake, "x");
        assert_eq!(x["output"]["code"], "curve_inspection_unavailable", "{x}");
    }

    /// A curve detail page carries the exact homogeneous control points; a lineage read
    /// reports the object's master and recipe facts; unported kinds stay refused by name.
    #[test]
    fn curve_pages_and_lineage_are_answered() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let mut ids = add(&mut doc, &[circle(2.0, 0.0), cube(0.0, 1.0)]);
        // An exact master that records its recipe (as an app producer stores it).
        let bytes = doc
            .exact_shape_of(hd::Id::parse_uuid(&ids[1]).unwrap())
            .unwrap();
        let o = doc
            .object_from_master(
                hd::Master::measure(bytes).unwrap(),
                doc.current_layer(),
                Some(r#"{"kind":"box","size":[1,1,1]}"#),
            )
            .unwrap();
        let mut t = doc.begin("recipe");
        ids[1] = t.add_object(o).unwrap().to_uuid_string();
        assert!(t.commit());
        let fake = run(
            &mut doc,
            "0000000000000000000000000000ae03",
            &[
                (
                    "p",
                    "narwhal_curve_detail_page",
                    json!({"object_id":ids[0],"page_kind":"control_points","start":0,"limit":4}),
                ),
                (
                    "q",
                    "narwhal_curve_detail_page",
                    json!({"object_id":ids[1],"page_kind":"control_points","start":0,"limit":4}),
                ),
                ("l", "narwhal_recipe_lineage", json!({"object_id":ids[1]})),
                ("i", "narwhal_inspect", json!({"object_id":ids[1]})),
            ],
        );
        let p = tool_result(&fake, "p");
        assert_eq!(p["is_error"], false, "{p}");
        let text = p["output"].to_string();
        let w = std::f64::consts::FRAC_1_SQRT_2;
        assert!(
            text.contains(&format!("{}", 2.0 * w)),
            "a homogeneous control point [2w, 2w, 0, w]: {p}"
        );
        let q = tool_result(&fake, "q");
        assert_eq!(q["output"]["code"], "curve_required", "{q}");
        let l = tool_result(&fake, "l");
        assert_eq!(l["is_error"], false, "{l}");
        assert_eq!(
            l["output"]["exactness_status"], "exact_master_present",
            "{l}"
        );
        let i = tool_result(&fake, "i");
        assert_ne!(i["output"]["code"], "not_implemented_in_native_host", "{i}");
    }

    /// MEASURED ai_modeling.py loft_input_report: each section's exact curve facts, in
    /// the order they were given; a non-curve section makes the whole read unavailable.
    #[test]
    fn loft_input_reports_read_the_exact_sections() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let open =
            hd::build::nurbs_curve(3, false, 2, 2, &[3.0, 0.0, 1.0, 4.0, 0.0, 1.0], &[0.0, 1.0])
                .unwrap();
        let ids = add(
            &mut doc,
            &[circle(2.0, 0.0), circle(1.0, 3.0), open, cube(9.0, 1.0)],
        );
        let fake = run(
            &mut doc,
            "0000000000000000000000000000ae04",
            &[
                (
                    "a",
                    "narwhal_loft_input_report",
                    json!({"sections":[ids[0], ids[1]]}),
                ),
                (
                    "b",
                    "narwhal_loft_input_report",
                    json!({"sections":[ids[1], ids[2]], "sample_count":8}),
                ),
                (
                    "c",
                    "narwhal_loft_input_report",
                    json!({"sections":[ids[0], ids[3]]}),
                ),
            ],
        );
        let a = tool_result(&fake, "a");
        assert_eq!(a["is_error"], false, "{a}");
        let o = &a["output"];
        assert_eq!(o["section_order"], json!([ids[0], ids[1]]), "{o}");
        assert_eq!(o["sample_count"], 16, "{o}");
        assert_eq!(o["mixed_open_closed"], false, "{o}");
        assert_eq!(o["has_unavailable_detail"], false, "{o}");
        let b = tool_result(&fake, "b");
        assert_eq!(b["is_error"], false, "{b}");
        assert_eq!(b["output"]["mixed_open_closed"], true, "{b}");
        assert_eq!(b["output"]["sample_count"], 8, "{b}");
        let c = tool_result(&fake, "c");
        assert_eq!(c["is_error"], true, "{c}");
        assert_eq!(c["output"]["code"], "loft_input_report_unavailable", "{c}");
    }
    /// MEASURED ai_modeling.py execute_pinned_read: the session's pin plan, each
    /// requested object's summary row read between two context captures, the session's
    /// page; an unknown object is missing; `inspect` (not ported) is never faked.
    #[test]
    fn pinned_reads_page_object_summaries() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let ids = add(&mut doc, &[cube(0.0, 1.0)]);
        let gone = "00000000-0000-0000-0000-00000000beef";
        let fake = run(
            &mut doc,
            "0000000000000000000000000000ae06",
            &[
                (
                    "o",
                    "narwhal_pinned_read",
                    json!({"action":"open","object_ids":[ids[0], gone],
                        "read_kinds":["object_summary"],"page_limit":8}),
                ),
                (
                    "i",
                    "narwhal_pinned_read",
                    json!({"action":"open","object_ids":[ids[0]],
                        "read_kinds":["inspect"],"page_limit":8}),
                ),
            ],
        );
        let o = tool_result(&fake, "o");
        assert_eq!(o["is_error"], false, "{o}");
        assert_eq!(o["output"]["status"], "ok", "{o}");
        let text = o["output"]["items"].to_string();
        assert!(text.contains(&ids[0]), "{o}");
        assert!(text.contains("Brep"), "the summary row's storage type: {o}");
        assert!(
            o["output"]["missing_object_ids"].to_string().contains(gone),
            "{o}"
        );
        let i = tool_result(&fake, "i");
        assert!(
            !i["output"]["items"].to_string().contains("\"inspect\""),
            "a brep without a recipe has no exact inspection: {i}"
        );
    }

    /// MEASURED ai_modeling.py inspect_object: a closed planar curve's NURBS net and its
    /// exact solid probe; a recipe solid measured on its OCCT shape with its edges; a
    /// one-face untrimmed brep's surface net; a brep without a recipe is refused.
    #[cfg(feature = "exact")]
    #[test]
    fn inspections_report_exact_facts() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let mut cv = vec![];
        for (x, y, wt) in [(3.0, 0.0, 1.0), (3.0, 3.0, w), (0.0, 3.0, 1.0)] {
            for z in [0.0, 5.0] {
                cv.extend([x * wt, y * wt, z * wt, wt]);
            }
        }
        let quarter = hd::build::nurbs_surface(
            true,
            [3, 2],
            [3, 2],
            &cv,
            &[0.0, 0.0, 2.0, 2.0],
            &[0.0, 5.0],
        )
        .unwrap();
        let face = hd::build::brep_from_surface(&quarter).unwrap();
        let mut ids = add(
            &mut doc,
            &[circle(2.0, 0.0), cube(0.0, 1.0), cube(5.0, 1.0), face],
        );
        let id = |s: &str| hd::Id::parse_uuid(s).unwrap();
        let bytes = doc.exact_shape_of(id(&ids[1])).unwrap();
        let o = doc
            .object_from_master(
                hd::Master::measure(bytes).unwrap(),
                doc.current_layer(),
                Some(r#"{"kind":"box","size":[1,1,1]}"#),
            )
            .unwrap();
        let f = doc.object(id(&ids[3])).unwrap().clone();
        let f = doc
            .object_with_geometry_user_string(&f, hd::RECIPE_KEY, Some(r#"{"kind":"surface"}"#))
            .unwrap();
        let mut t = doc.begin("recipe");
        ids[1] = t.add_object(o).unwrap().to_uuid_string();
        t.replace_object(f).unwrap();
        assert!(t.commit());
        let gone = "00000000-0000-0000-0000-00000000beef";
        let calls: Vec<(String, Value)> = [&ids[0], &ids[1], &ids[2], &ids[3]]
            .iter()
            .map(|s| s.to_string())
            .chain([gone.to_string()])
            .enumerate()
            .map(|(k, s)| (format!("i{k}"), json!({"object_id":s})))
            .collect();
        let mut calls: Vec<(&str, &str, Value)> = calls
            .iter()
            .map(|(k, a)| (k.as_str(), "narwhal_inspect", a.clone()))
            .collect();
        calls.push((
            "p",
            "narwhal_pinned_read",
            json!({"action":"open","object_ids":[ids[0]],"read_kinds":["inspect"],"page_limit":8}),
        ));
        let fake = run(&mut doc, "0000000000000000000000000000ae07", &calls);
        let c = tool_result(&fake, "i0");
        assert_eq!(c["is_error"], false, "{c}");
        let c = &c["output"];
        assert_eq!(c["type"], "NurbsCurve", "{c}");
        assert_eq!(
            (c["closed"].clone(), c["planar"].clone()),
            (json!(true), json!(true))
        );
        assert_eq!(c["degree"], 2, "{c}");
        assert_eq!(c["nurbs"]["available"], true, "{c}");
        assert_eq!(c["nurbs"]["points"].as_array().unwrap().len(), 9, "{c}");
        assert_eq!(c["profile_usable_for_solid"], true, "{c}");
        let b = tool_result(&fake, "i1");
        assert_eq!(b["is_error"], false, "{b}");
        let b = &b["output"];
        assert_eq!(b["solid"], true, "{b}");
        // The fixture's master is the openNURBS box: its flat bilinear faces are
        // read as exact planes (NHF plane kind), never as B-spline patches.
        assert_eq!(b["face_types"], json!({"PLANE":6}), "{b}");
        assert!((b["volume"].as_f64().unwrap() - 1.0).abs() < 1e-9, "{b}");
        assert_eq!(b["recipe_kind"], "box", "{b}");
        assert_eq!(b["edge_count"], 12, "{b}");
        assert_eq!(b["edges"].as_array().unwrap().len(), 12, "{b}");
        assert_eq!(b["edges_truncated"], false, "{b}");
        assert_eq!(b["edges"][0]["degree"], 1, "{b}");
        let rev = b["revision_token"].as_str().unwrap_or("");
        assert!(
            rev.starts_with("docrev:"),
            "the object's revision witness: {b}"
        );
        assert_eq!(b["edges"][0]["source_revision"], rev, "{b}");
        let r = tool_result(&fake, "i2");
        assert_eq!(r["is_error"], true, "{r}");
        assert_eq!(r["output"]["code"], "exact_measurement_unavailable", "{r}");
        let s = tool_result(&fake, "i3");
        assert_eq!(s["is_error"], false, "{s}");
        let sd = &s["output"]["surface_data"];
        assert_eq!(sd["available"], true, "{s}");
        assert_eq!(
            (sd["count_u"].clone(), sd["count_v"].clone()),
            (json!(3), json!(2))
        );
        assert_eq!(sd["knots_u"], json!([0.0, 0.0, 0.0, 2.0, 2.0, 2.0]), "{s}");
        assert_eq!(sd["points"][1][0], json!([3.0 * w, 3.0 * w, 0.0, w]), "{s}");
        let g = tool_result(&fake, "i4");
        assert_eq!(g["output"]["code"], "object_not_found", "{g}");
        assert_eq!(g["is_error"], true, "{g}");
        let p = tool_result(&fake, "p");
        assert_eq!(p["output"]["status"], "ok", "{p}");
        let items = p["output"]["items"].to_string();
        assert!(
            items.contains("profile_usable_for_solid"),
            "the row's inspection: {p}"
        );
    }

    /// MEASURED automation_tools.py measure_current_geometry: verification measures the
    /// exact master fresh with the object's revision witness (the token an inspection
    /// reports); a stale revision or an untagged brep is never verified.
    #[cfg(feature = "exact")]
    #[test]
    fn verification_measures_with_the_revision_witness() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let mut ids = add(&mut doc, &[cube(0.0, 1.0), cube(5.0, 1.0)]);
        let bytes = doc
            .exact_shape_of(hd::Id::parse_uuid(&ids[0]).unwrap())
            .unwrap();
        let o = doc
            .object_from_master(
                hd::Master::measure(bytes).unwrap(),
                doc.current_layer(),
                Some(r#"{"kind":"box","size":[1,1,1]}"#),
            )
            .unwrap();
        // A recipe but no representation tag: undeclared, never authoritative.
        let f = doc
            .object(hd::Id::parse_uuid(&ids[1]).unwrap())
            .unwrap()
            .clone();
        let f = doc
            .object_with_geometry_user_string(&f, hd::RECIPE_KEY, Some(r#"{"kind":"box"}"#))
            .unwrap();
        let mut t = doc.begin("recipe");
        ids[0] = t.add_object(o).unwrap().to_uuid_string();
        t.replace_object(f).unwrap();
        assert!(t.commit());
        let session = "0000000000000000000000000000ae08";
        let fake = run(
            &mut doc,
            session,
            &[("i", "narwhal_inspect", json!({"object_id":ids[0]}))],
        );
        let rev = tool_result(&fake, "i")["output"]["revision_token"].clone();
        assert!(rev.is_string(), "{rev}");
        let claims = json!({"airtight":true,"volume":1.0});
        let verify = |object: &str, expected: &Value| {
            json!({"call_id":"made","object_id":object,"expected_revision":expected,
                "claims":claims})
        };
        let fake = run(
            &mut doc,
            session,
            &[
                ("v", "narwhal_verify", verify(&ids[0], &rev)),
                (
                    "s",
                    "narwhal_verify",
                    verify(&ids[0], &json!("docrev:0:stale")),
                ),
                ("u", "narwhal_verify", verify(&ids[1], &rev)),
            ],
        );
        let v = tool_result(&fake, "v");
        assert_eq!(v["output"]["status"], "verified", "{v}");
        assert_eq!(v["output"]["revision"], rev, "{v}");
        let s = tool_result(&fake, "s");
        assert_eq!(s["output"]["status"], "stale", "{s}");
        let u = tool_result(&fake, "u");
        assert_eq!(
            u["output"]["reason"], "non_authoritative_geometry_measurement",
            "{u}"
        );
        // Any committed document change makes the witness stale.
        let mut t = doc.begin("rename");
        t.delete_object(hd::Id::parse_uuid(&ids[1]).unwrap())
            .unwrap();
        assert!(t.commit());
        let fake = run(
            &mut doc,
            session,
            &[("v", "narwhal_verify", verify(&ids[0], &rev))],
        );
        let v = tool_result(&fake, "v");
        assert_eq!(v["output"]["status"], "stale", "{v}");
    }

    /// MEASURED ai_modeling.py sample_surface: the exact single untrimmed surface (a bare
    /// surface or a one-face untrimmed brep) is evaluated at the mapped raw parameters; a
    /// closed solid or a trimmed disc is `surface_samples_unavailable`.
    #[test]
    fn surface_samples_read_the_exact_surface() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        // A rational quarter cylinder of radius 3 (u: the arc on [0, 2]; v: z on [0, 5]).
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let mut cv = vec![];
        for (x, y, wt) in [(3.0, 0.0, 1.0), (3.0, 3.0, w), (0.0, 3.0, 1.0)] {
            for z in [0.0, 5.0] {
                cv.extend([x * wt, y * wt, z * wt, wt]);
            }
        }
        let quarter = hd::build::nurbs_surface(
            true,
            [3, 2],
            [3, 2],
            &cv,
            &[0.0, 0.0, 2.0, 2.0],
            &[0.0, 5.0],
        )
        .unwrap();
        let face = hd::build::brep_from_surface(&quarter).unwrap();
        // One face, but trimmed by its circle: not an untrimmed surface.
        let disc = hd::build::planar_face(&circle(1.0, 0.0), &[]).unwrap();
        let ids = add(&mut doc, &[quarter, face, cube(9.0, 1.0), disc]);
        let uv = json!([[0.5, 0.5], [0.25, 1.0]]);
        let fake = run(
            &mut doc,
            "0000000000000000000000000000ae05",
            &[
                (
                    "s",
                    "narwhal_surface_samples",
                    json!({"object_id":ids[0],"uv_pairs":uv}),
                ),
                (
                    "f",
                    "narwhal_surface_samples",
                    json!({"object_id":ids[1],"uv_pairs":uv}),
                ),
                (
                    "c",
                    "narwhal_surface_samples",
                    json!({"object_id":ids[2],"uv_pairs":uv}),
                ),
                (
                    "r",
                    "narwhal_surface_samples",
                    json!({"object_id":ids[3],"uv_pairs":uv}),
                ),
            ],
        );
        for call in ["s", "f"] {
            let r = tool_result(&fake, call);
            assert_eq!(r["is_error"], false, "{r}");
            let rows = r["output"]["samples"].as_array().expect("samples");
            assert_eq!(rows.len(), 2, "{r}");
            assert_eq!(rows[0]["raw_uv"], json!([1.0, 2.5]), "{r}");
            assert_eq!(rows[1]["raw_uv"], json!([0.5, 5.0]), "{r}");
            for row in rows {
                let p: Vec<f64> = serde_json::from_value(row["point"].clone()).unwrap();
                let rad = (p[0] * p[0] + p[1] * p[1]).sqrt();
                assert!((rad - 3.0).abs() < 1e-12, "on the exact cylinder: {row}");
            }
            let p: Vec<f64> = serde_json::from_value(rows[0]["point"].clone()).unwrap();
            // The rational arc's parameter midpoint is the 45-degree point.
            assert!(
                (p[0] - p[1]).abs() < 1e-12 && (p[2] - 2.5).abs() < 1e-12,
                "{r}"
            );
        }
        for call in ["c", "r"] {
            let r = tool_result(&fake, call);
            assert_eq!(r["is_error"], true, "{r}");
            assert_eq!(r["output"]["code"], "surface_samples_unavailable", "{r}");
        }
    }

    /// MEASURED ai_modeling.py reconcile_resume: the capsule's committed objects are read
    /// from the current document (existence by id, then an inspection) and the
    /// session's Rust reconciliation reports them; a present object is read (unverifiable without a
    /// baseline), a deleted one is missing, and the stale document is still refused.
    #[cfg(feature = "exact")]
    #[test]
    fn resume_reconciliation_reads_the_current_document() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let raw = add(&mut doc, &[cube(0.0, 2.0)]);
        let raw = hd::Id::parse_uuid(&raw[0]).unwrap();
        let bytes = doc.exact_shape_of(raw).unwrap();
        let o = doc
            .object_from_master(
                hd::Master::measure(bytes).unwrap(),
                doc.current_layer(),
                Some(r#"{"kind":"box","size":[2,2,2]}"#),
            )
            .unwrap();
        let mut t = doc.begin("recipe");
        let ids = [t.add_object(o).unwrap().to_uuid_string()];
        t.delete_object(raw).unwrap();
        assert!(t.commit());
        let gone = "0000aaaa-0000-4000-8000-00000000000b";
        let session = "0000000000000000000000000000ae09";
        let committed = |oid: &str, call: &str| {
            json!({"object_id":oid,"call_id":call,"step_id":null,
                "operation":"narwhal_model","undo_serial":1})
        };
        let capsule = json!({"schema":"narwhal.ai.resume_capsule.v1","version":1,
            "document":{"document_context":session,"document_fingerprint":"f".repeat(64),
                "units":"Millimeters","undo_top_serial":1},
            "user_intent":["a block"],"omitted_intents":0,
            "committed_objects":[committed(&ids[0],"c1"),committed(gone,"c2")],
            "receipts":[],"unresolved_work":[],"spent_call_ids":["c1","c2"],
            "authority_carried":false,"requires_current_reads":true,
            "requires_fresh_authority":true});
        let fake = run(
            &mut doc,
            session,
            &[(
                "r",
                "narwhal_reconcile_resume",
                json!({"capsule_json":capsule.to_string()}),
            )],
        );
        let r = tool_result(&fake, "r");
        assert_eq!(r["is_error"], false, "{r}");
        let out = &r["output"];
        assert_eq!(out["status"], "resume_reconciliation_report", "{r}");
        let report = &out["report"];
        assert_eq!(report["resume_refusal_preserved"], true, "{r}");
        let objects = report["objects"].as_array().expect("objects");
        let entry = |oid: &str| {
            objects
                .iter()
                .find(|o| o["object_id"] == oid)
                .cloned()
                .unwrap_or(Value::Null)
        };
        // Read, but a v1 capsule records no baseline: never claimed unchanged.
        assert_eq!(entry(&ids[0])["category"], "unverifiable", "{r}");
        assert_eq!(entry(&ids[0])["reason"], "no_comparable_baseline", "{r}");
        assert_eq!(entry(gone)["category"], "missing", "{r}");
        assert_eq!(
            report["document"]["existing_object_ids_complete"], true,
            "{r}"
        );
        assert_eq!(entry(&ids[0])["read_completed"], true, "{r}");
        assert_eq!(entry(&ids[0])["present_in_document"], true, "{r}");
        assert_eq!(entry(gone)["present_in_document"], false, "{r}");
    }

    /// MEASURED ai_modeling.py build_context_pack_with_workflow: the provider's
    /// selection is validated by the session, the object summaries (and, asked for, the
    /// curve detail) are read from the document, and the session's builder returns the
    /// exact bounded pack.
    #[test]
    fn context_pack_reads_the_selected_objects() {
        let mut doc = crate::authority::Authority::new().unwrap().doc;
        let ids = add(&mut doc, &[circle(2.0, 0.0)]);
        let gone = "0000aaaa-0000-4000-8000-00000000000c";
        let fake = run(
            &mut doc,
            "0000000000000000000000000000ae0a",
            &[(
                "p",
                "narwhal_context_pack",
                json!({"object_ids":[ids[0],gone],"read_kinds":["scalar","curve_detail"],
                        "budget_bytes":16384}),
            )],
        );
        let p = tool_result(&fake, "p");
        assert_eq!(p["is_error"], false, "{p}");
        let pack = &p["output"];
        assert_eq!(
            pack["consumed_bytes"],
            pack.to_string().len(),
            "the exact serialized size: {p}"
        );
        let objects = pack["objects"].as_array().expect("objects");
        assert_eq!(objects.len(), 1, "{p}");
        assert_eq!(objects[0]["object_id"], ids[0], "{p}");
        assert_eq!(objects[0]["scalar_facts"]["object_id"], ids[0], "{p}");
        assert_eq!(objects[0]["detail"]["status"], "available", "{p}");
        assert_eq!(
            objects[0]["detail"]["value"]["value"]["closed"], true,
            "{p}"
        );
        assert_eq!(
            pack["unavailable"],
            json!([{"object_id":gone,"reason":"object_not_found"}]),
            "{p}"
        );
    }
}
