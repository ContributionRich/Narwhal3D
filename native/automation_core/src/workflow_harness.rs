//! Test-only client of the public `narwhal_workflow_json` C ABI: the same envelopes the
//! host adapter sends (create, begin, complete, results, resolve_call, close), with literal
//! provider wire fixtures. No HTTP, host objects or geometry.
use crate::{OUTPUT_CAPACITY, SESSIONS, narwhal_workflow_json};
use serde_json::{Value, json};

pub const DOC: &str = "00000000000000000000000000000001";
pub const OBJECT: &str = "00000000-0000-0000-0000-000000000001";
pub const PROVIDERS: [&str; 4] = [
    "openai",
    "openai_compatible",
    "anthropic",
    "openai_responses",
];
pub const RESPONSES: &str = "openai_responses";

/// One ABI call. `Err` is a local refusal: `status` failed without a turn token.
pub fn rpc(handle: u64, request: &Value) -> Result<Value, Value> {
    let raw = serde_json::to_vec(request).unwrap();
    let mut output = vec![0u8; OUTPUT_CAPACITY];
    // Test-owned nonoverlapping buffers satisfy the FFI contract.
    let size = unsafe {
        narwhal_workflow_json(
            handle,
            raw.as_ptr(),
            raw.len(),
            output.as_mut_ptr(),
            output.len(),
        )
    };
    assert!(size > 0 && size as usize <= output.len());
    let value: Value = serde_json::from_slice(&output[..size as usize]).unwrap();
    if value["status"] == "failed" && value.get("token").is_none() {
        return Err(value);
    }
    Ok(value)
}

pub fn code(result: Result<Value, Value>) -> String {
    result.expect_err("expected a refusal")["code"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[derive(Clone)]
pub struct Turn {
    pub timeout_ms: u64,
    pub max_tokens: u64,
}
impl Default for Turn {
    fn default() -> Self {
        Self {
            timeout_ms: 30_000,
            max_tokens: 8192,
        }
    }
}

pub struct Session {
    pub handle: u64,
    pub provider: String,
    pub model: String,
    pub endpoint: String,
    pub document: String,
    pub allow_reads: bool,
    pub include_selection: bool,
}
impl Session {
    pub fn new(provider: &str) -> Self {
        Self::open(provider, true)
    }
    pub fn open(provider: &str, allow_reads: bool) -> Self {
        let endpoint = match provider {
            "anthropic" => "https://api.anthropic.com",
            "openai_compatible" => "http://127.0.0.1:1234/v1",
            _ => "https://api.openai.com/v1",
        };
        let mut session = Self {
            handle: 0,
            provider: provider.into(),
            model: "fixture".into(),
            endpoint: endpoint.into(),
            document: DOC.into(),
            allow_reads,
            include_selection: true,
        };
        let created = session
            .exchange(json!({"op":"create","binding":session.binding()}))
            .unwrap();
        session.handle = created["handle"].as_u64().unwrap();
        session
    }
    /// The disabled primitive catalog, reachable only from `cfg(test)`.
    pub fn with_primitive_fixtures(provider: &str) -> Self {
        let session = Self::new(provider);
        SESSIONS
            .get()
            .unwrap()
            .lock()
            .unwrap()
            .items
            .get_mut(&session.handle)
            .unwrap()
            .enable_primitive_fixture_catalog();
        session
    }
    pub fn advance_review_clock(&self, delta_ms: u64) {
        SESSIONS
            .get()
            .unwrap()
            .lock()
            .unwrap()
            .items
            .get_mut(&self.handle)
            .unwrap()
            .advance_review_fixture_clock(delta_ms)
            .unwrap();
    }
    pub fn binding(&self) -> Value {
        self.binding_for(&self.document)
    }
    /// A callback bound to another document never carries this session's read grant.
    pub fn binding_for(&self, document: &str) -> Value {
        json!({"config":{"provider_id":self.provider,"model":self.model,"endpoint":self.endpoint,
                "credential_env":"TEST_KEY","allow_insecure_remote":false,
                "include_selection":self.include_selection},
            "document_context":document,
            "allow_reads":self.allow_reads && document == self.document})
    }
    pub fn exchange(&self, request: Value) -> Result<Value, Value> {
        rpc(self.handle, &request)
    }
    pub fn begin(&self, text: Option<&str>, turn: Turn) -> Result<Value, Value> {
        self.exchange(
            json!({"op":"begin","binding":self.binding(),"text":text,"context":null,
            "timeout_ms":turn.timeout_ms,"max_tokens":turn.max_tokens}),
        )
    }
    pub fn ask(&self, text: &str) -> Value {
        self.begin(Some(text), Turn::default()).unwrap()
    }
    pub fn resume(&self) -> Value {
        self.begin(None, Turn::default()).unwrap()
    }
    pub fn raw(&self, prepared: &Value, raw: &str) -> Value {
        self.exchange(
            json!({"op":"complete","token":prepared["token"],"binding":self.binding(),
            "raw":raw,"failure":null,"physical_http_cancelled":false}),
        )
        .unwrap()
    }
    pub fn transport_failure(&self, prepared: &Value, failure: Option<&str>) -> Value {
        self.exchange(
            json!({"op":"complete","token":prepared["token"],"binding":self.binding(),
            "raw":null,"failure":failure,"physical_http_cancelled":false}),
        )
        .unwrap()
    }
    pub fn reply(&self, prepared: &Value, data: &Value) -> Value {
        self.raw(prepared, &data.to_string())
    }
    /// The provider's answer in its own wire format, with opaque Responses replay state.
    pub fn finish(&self, prepared: &Value, text: &str, calls: &[(&str, &str, Value)]) -> Value {
        self.reply(
            prepared,
            &wire(&self.provider, text, calls, "opaque-replay-canary"),
        )
    }
    pub fn results(&self, token: &Value, results: Value) -> Result<Value, Value> {
        self.exchange(
            json!({"op":"results","token":token,"binding":self.binding(),"results":results}),
        )
    }
    pub fn resolve(&self, token: &Value, call_id: &str) -> Result<Value, Value> {
        self.exchange(
            json!({"op":"resolve_call","token":token,"binding":self.binding(),"call_id":call_id}),
        )
    }
    /// A call answered by native policy itself, never by a host reader.
    pub fn native_result(&self, token: &Value, call_id: &str) -> Value {
        let plan = self.resolve(token, call_id).unwrap();
        assert_eq!(
            plan["kind"], "result",
            "must not route to a host reader: {plan}"
        );
        plan["output"].clone()
    }
    pub fn state(&self) -> Value {
        self.exchange(json!({"op":"state"})).unwrap()
    }
    pub fn cancel(&self) -> Value {
        self.exchange(json!({"op":"cancel"})).unwrap()
    }
    pub fn close(&mut self) {
        if self.handle != 0 {
            self.exchange(json!({"op":"close"})).unwrap();
            self.handle = 0;
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let _ = rpc(self.handle, &json!({"op":"close"}));
        } else {
            self.close();
        }
    }
}

/// Equality of JSON values in which `20` and `20.0` are the same number.
pub fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|w| same(v, w)))
        }
        _ => left == right,
    }
}
pub fn strings<'a>(rows: &'a Value, key: &str) -> Vec<&'a str> {
    rows.as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r[key].as_str())
        .collect()
}

pub fn row(call_id: &str, output: Value) -> Value {
    json!({"call_id":call_id,"output":output,"is_error":false})
}

pub fn message(text: &str, id: &str) -> Value {
    json!({"id":id,"type":"message","role":"assistant","status":"completed","phase":"final_answer",
        "content":[{"type":"output_text","text":text,"annotations":[]}]})
}
pub fn function(call_id: &str, item_id: &str, name: &str, arguments: &str) -> Value {
    json!({"type":"function_call","id":item_id,"call_id":call_id,"name":name,
        "arguments":arguments,"status":"completed"})
}
pub fn reasoning(opaque: &str, id: &str) -> Value {
    json!({"id":id,"type":"reasoning","summary":[],"encrypted_content":opaque})
}
pub fn response(items: Vec<Value>) -> Value {
    json!({"id":"resp_1","object":"response","status":"completed","output":items,
        "usage":{"output_tokens":5}})
}

pub fn wire(provider: &str, text: &str, calls: &[(&str, &str, Value)], opaque: &str) -> Value {
    match provider {
        RESPONSES => {
            let mut items = vec![reasoning(opaque, "rs_1"), message(text, "msg_1")];
            items.extend(calls.iter().map(|(id, name, args)| {
                function(id, &format!("item-{id}"), name, &args.to_string())
            }));
            response(items)
        }
        "anthropic" => {
            let mut blocks = Vec::new();
            if !text.is_empty() {
                blocks.push(json!({"type":"text","text":text}));
            }
            blocks.extend(calls.iter().map(
                |(id, name, args)| json!({"type":"tool_use","id":id,"name":name,"input":args}),
            ));
            json!({"role":"assistant","content":blocks,
                "stop_reason":if calls.is_empty() {"end_turn"} else {"tool_use"},
                "usage":{"output_tokens":5}})
        }
        _ => {
            let mut message = json!({"role":"assistant",
                "content":if text.is_empty() {Value::Null} else {json!(text)}});
            if !calls.is_empty() {
                message["tool_calls"] = calls
                    .iter()
                    .map(|(id, name, args)| {
                        json!({"id":id,"type":"function",
                            "function":{"name":name,"arguments":args.to_string()}})
                    })
                    .collect();
            }
            json!({"choices":[{"message":message,
                    "finish_reason":if calls.is_empty() {"stop"} else {"tool_calls"}}],
                "usage":{"completion_tokens":5}})
        }
    }
}

pub fn box_context() -> Value {
    json!({"document_session":DOC,"layer_id":"00000000-0000-0000-0000-000000000002",
        "units":"Millimeters","tolerance":0.01,"layer_available":true,"command_idle":true,
        "undo_ready":true})
}

pub fn review_context() -> Value {
    json!({"append":box_context(),"undo_top_serial":0,"undo_next_serial":1})
}

/// Re-run one test alone in a child process, so process-wide facts (resident memory, the
/// environment) belong to it. True in the child.
pub fn isolated(test: &str, environment: &[(&str, &str)]) -> bool {
    const CHILD: &str = "NARWHAL_WORKFLOW_ISOLATED_TEST";
    if std::env::var(CHILD).as_deref() == Ok(test) {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(CHILD, test)
        .envs(environment.iter().copied())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && text.contains("test result: ok. 1 passed"),
        "isolated {test} failed: {text}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    false
}
