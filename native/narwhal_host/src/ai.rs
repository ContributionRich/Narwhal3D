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

/// `(id, label)` in the Blender host's order (MEASURED ai_assistant.PROVIDERS).
pub const PROVIDERS: [(&str, &str); 4] = [
    ("openai", "OpenAI Chat Completions"),
    ("anthropic", "Anthropic"),
    ("openai_compatible", "OpenAI-compatible / LM Studio"),
    ("openai_responses", "OpenAI Responses"),
];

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

/// One workflow exchange through the C ABI (in-process). Err: a local refusal code.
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
    /// The call waiting for the person's approval.
    /// (call id, workflow ticket, MCP request id) of the batch awaiting the person.
    reviewing: Option<(String, Value, String)>,
    request_seq: u64,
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
        })
    }

    pub fn config(&self) -> &AiConfig {
        &self.config
    }

    /// The pending batch's card text (the approval the person must give).
    pub fn review_text(&self) -> Option<String> {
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
        if self.worker.is_some() || self.reviewing.is_some() {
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
                    self.rows
                        .push(json!({"call_id":call.id,"output":plan["output"],"is_error":false}));
                }
                Some("application_read") if plan["tool"].is_string() => {
                    let tool = plan["tool"].as_str().unwrap_or("");
                    let args = plan["arguments"].to_string();
                    let row = match self.auto.execute(doc, facts, tool, args.as_bytes()) {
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
                Some("modeling_batch") => {
                    if let Some(row) = self.stage_batch(doc, facts, &token, &call.id, &plan) {
                        self.rows.push(row);
                    } else {
                        return false;
                    }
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
        let args = json!({"request_id":request_id,"batch":plan["arguments"]}).to_string();
        let code = match self
            .auto
            .execute(doc, facts, "narwhal.model", args.as_bytes())
        {
            Outcome::Result(_) if self.auto.pending_review().is_some() => {
                self.reviewing = Some((call.to_string(), ticket, request_id));
                self.status = "review";
                self.say("status", "Waiting for your approval of the change");
                return None;
            }
            Outcome::Result(_) => "modeling_not_staged".to_string(),
            Outcome::Error(code) => code.to_string(),
            Outcome::Revoked | Outcome::Failed => "automation_failed".to_string(),
        };
        // The automation tools refused: the workflow's ticket is declined, so its
        // receipt and the answer to the model agree.
        let _ = self.workflow_decide(&ticket, doc, facts, false);
        refuse(&code)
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

    /// The person's decision on the staged batch: approval runs it as ONE Undo record.
    pub fn decide(&mut self, doc: &mut hd::Document, facts: &HostFacts, allow: bool) -> Step {
        let Some((call, ticket, request_id)) = self.reviewing.take() else {
            return Step::default();
        };
        let before = doc.undo_count();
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
                // The workflow refused the receipt: take the change back out (one record).
                if doc.undo_count() > before {
                    let _ = doc.undo();
                }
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
        let applied = doc.undo_count() > before;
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

    /// Whether a turn is in flight (for the host's frame pacing).
    pub fn busy(&self) -> bool {
        self.worker.is_some()
    }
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
        let mut all = Step::default();
        for _ in 0..500 {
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
}
