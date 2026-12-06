//! Bounded native HTTP/1.1 transport with physical TCP socket cancellation.
//!
//! Owns endpoint/scheme validation, loopback/insecure-remote rules, redirect
//! refusal, credential isolation, size/read/deadline bounds, explicit
//! cancellation stages (`preflight`, `dns`, `connect`, `headers`, `body`,
//! `cleanup`, `finished`), and slot release on socket abort.
//!
//! Connect is not itself a socket witness: cancellation before the actual
//! SocketAddr connect future is polled reports false. A Pending poll witnesses
//! an initiated Tokio socket; true requires its drop and worker completion.
//! Cancel waits at most 500ms: absent completion acknowledgement it reports
//! false (the eventual worker outcome may subsequently confirm physical abort).
//! Real pending-connect/drop acknowledgement is qualified on Linux loopback;
//! Windows pending-connect behavior is not qualified by that fixture.

use crate::{
    conversation::{Binding, Token},
    provider::Provider,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fmt,
    future::{Future, poll_fn},
    io::ErrorKind,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    runtime::Builder,
};
use tokio_util::sync::CancellationToken;

pub const MAX_TRANSPORT_SLOTS: usize = 2;
pub const MAX_REQUEST_BYTES: usize = 256 * 1024;
pub const MAX_RESPONSE_BYTES: usize = 512 * 1024;
pub const MAX_HEADER_BYTES: usize = 32 * 1024;
pub const MAX_READ_CALLS: usize = 1024;
pub const MAX_TIMEOUT_MS: u64 = 300_000;
const READ_CHUNK_BYTES: usize = 64 * 1024;
const CANCEL_WAIT_MS: u64 = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportStage {
    Preflight,
    Dns,
    Connect,
    Headers,
    Body,
    Cleanup,
    Finished,
}

pub struct HttpTurnRequest {
    pub conversation: u64,
    pub token: Option<Token>,
    pub binding: Binding,
    pub body: Value,
    pub timeout_ms: u64,
    pub api_key: Option<String>,
}

impl fmt::Debug for HttpTurnRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpTurnRequest")
            .field("conversation", &self.conversation)
            .field("token", &self.token)
            .field("provider", &self.binding.config.provider_id)
            .field("timeout_ms", &self.timeout_ms)
            .field("api_key", &"<redacted>")
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpTurnOutcome {
    pub status: &'static str,
    pub token: Option<Token>,
    pub raw: Option<String>,
    pub failure: Option<&'static str>,
    pub http_status: Option<u16>,
    pub physical_http_cancelled: bool,
    pub stage: TransportStage,
}

impl fmt::Debug for HttpTurnOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpTurnOutcome")
            .field("status", &self.status)
            .field("token", &self.token)
            .field("raw_bytes", &self.raw.as_ref().map(String::len))
            .field("failure", &self.failure)
            .field("http_status", &self.http_status)
            .field("physical_http_cancelled", &self.physical_http_cancelled)
            .field("stage", &self.stage)
            .finish()
    }
}

impl HttpTurnOutcome {
    fn ok(token: Option<Token>, raw: String, http_status: u16) -> Self {
        Self {
            status: "completed",
            token,
            raw: Some(raw),
            failure: None,
            http_status: Some(http_status),
            physical_http_cancelled: false,
            stage: TransportStage::Finished,
        }
    }

    fn fail(
        token: Option<Token>,
        failure: &'static str,
        http_status: Option<u16>,
        physical_http_cancelled: bool,
        stage: TransportStage,
    ) -> Self {
        let status = match failure {
            "cancelled" => "cancelled",
            "timeout" => "timeout",
            _ => "transport_failed",
        };
        Self {
            status,
            token,
            raw: None,
            failure: Some(failure),
            http_status,
            physical_http_cancelled,
            stage,
        }
    }

    pub fn to_json(&self) -> Value {
        let mut out = json!({
            "status": self.status,
            "token": self.token,
            "raw": self.raw,
            "failure": self.failure,
            "http_status": self.http_status,
            "physical_http_cancelled": self.physical_http_cancelled,
            "stage": self.stage,
        });
        if let Some(code) = self.failure {
            out["code"] = json!(code);
        }
        out
    }
}

struct ActiveSlot {
    conversation: u64,
    token: Option<Token>,
    stage: TransportStage,
    cancel: CancellationToken,
    cancelled: bool,
    physically_aborted: bool,
    socket_live: bool,
    done: Arc<(Mutex<Completion>, Condvar)>,
}

#[derive(Default)]
struct TransportRegistry {
    slots: HashMap<u64, ActiveSlot>,
}

static REGISTRY: OnceLock<Mutex<TransportRegistry>> = OnceLock::new();
static NEXT_SLOT_ID: AtomicU64 = AtomicU64::new(1);

fn registry() -> &'static Mutex<TransportRegistry> {
    REGISTRY.get_or_init(|| Mutex::new(TransportRegistry::default()))
}

#[derive(Default)]
struct Completion {
    finished: bool,
    physically_aborted: bool,
}

struct SlotGuard {
    slot_id: u64,
    done: Arc<(Mutex<Completion>, Condvar)>,
}

impl SlotGuard {
    fn acquire(conversation: u64, token: Option<Token>) -> Option<(Self, CancellationToken)> {
        let mut guard = registry().lock().ok()?;
        if guard.slots.len() >= MAX_TRANSPORT_SLOTS {
            return None;
        }
        let slot_id = NEXT_SLOT_ID.fetch_add(1, Ordering::Relaxed);
        let cancel = CancellationToken::new();
        let done = Arc::new((Mutex::new(Completion::default()), Condvar::new()));
        guard.slots.insert(
            slot_id,
            ActiveSlot {
                conversation,
                token,
                stage: TransportStage::Preflight,
                cancel: cancel.clone(),
                cancelled: false,
                physically_aborted: false,
                socket_live: false,
                done: done.clone(),
            },
        );
        Some((Self { slot_id, done }, cancel))
    }

    fn transition(&self, next: TransportStage) -> Result<bool, TransportStage> {
        let Ok(mut guard) = registry().lock() else {
            return Err(self.stage_fallback());
        };
        let Some(slot) = guard.slots.get_mut(&self.slot_id) else {
            return Err(TransportStage::Cleanup);
        };
        if slot.cancelled {
            return Err(slot.stage);
        }
        slot.stage = next;
        Ok(false)
    }

    fn finish_stage(&self) -> (bool, TransportStage) {
        let Ok(mut guard) = registry().lock() else {
            return (false, TransportStage::Cleanup);
        };
        let Some(slot) = guard.slots.get_mut(&self.slot_id) else {
            return (false, TransportStage::Cleanup);
        };
        // Called only after the connect future or established stream was dropped.
        slot.physically_aborted |= slot.socket_live;
        slot.socket_live = false;
        let physical = slot.physically_aborted;
        let stage = slot.stage;
        slot.stage = TransportStage::Cleanup;
        (physical, stage)
    }

    fn mark_timeout_abort(&self) -> (bool, TransportStage) {
        let Ok(mut guard) = registry().lock() else {
            return (false, TransportStage::Cleanup);
        };
        let Some(slot) = guard.slots.get_mut(&self.slot_id) else {
            return (false, TransportStage::Cleanup);
        };
        let stage = slot.stage;
        let physical = slot.physically_aborted || slot.socket_live;
        slot.socket_live = false;
        if physical {
            slot.physically_aborted = true;
        }
        slot.stage = TransportStage::Cleanup;
        (physical, stage)
    }

    fn poll_connect<F: Future<Output = std::io::Result<TcpStream>>>(
        &self,
        future: Pin<&mut F>,
        cx: &mut Context<'_>,
    ) -> Poll<std::io::Result<TcpStream>> {
        // Serialize cancellation with the real nonblocking socket poll. SocketAddr
        // resolution is already complete: Tokio creates/initiates the socket before
        // this future can return Pending. A stage callback alone proves nothing.
        let Ok(mut reg) = registry().lock() else {
            return Poll::Ready(Err(std::io::Error::other("transport unavailable")));
        };
        let Some(slot) = reg.slots.get_mut(&self.slot_id) else {
            return Poll::Ready(Err(std::io::Error::other("transport unavailable")));
        };
        if slot.cancelled {
            return Poll::Pending;
        }
        let polled = future.poll(cx);
        slot.socket_live = !matches!(&polled, Poll::Ready(Err(_)));
        #[cfg(test)]
        let cancel = slot.cancel.clone();
        drop(reg);
        #[cfg(test)]
        if polled.is_pending() {
            run_test_connect_pending_hook(&cancel);
        }
        polled
    }

    fn stage_fallback(&self) -> TransportStage {
        TransportStage::Cleanup
    }
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        let physically_aborted = registry()
            .lock()
            .ok()
            .and_then(|mut reg| reg.slots.remove(&self.slot_id))
            .is_some_and(|slot| slot.physically_aborted);
        if let Ok(mut completion) = self.done.0.lock() {
            completion.physically_aborted = physically_aborted;
            completion.finished = true;
            self.done.1.notify_all();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CancelReport {
    pub cancelled_slots: usize,
    pub physical_http_cancelled: bool,
    pub stages: Vec<TransportStage>,
}

pub fn cancel_conversation(conversation: u64) -> CancelReport {
    cancel_matching(|slot| slot.conversation == conversation)
}

pub fn cancel_target(conversation: Option<u64>, token: Option<&Token>) -> CancelReport {
    cancel_matching(|slot| {
        conversation.is_none_or(|conv| slot.conversation == conv)
            && token.is_none_or(|tok| slot.token.as_ref() == Some(tok))
    })
}

fn cancel_matching(predicate: impl Fn(&ActiveSlot) -> bool) -> CancelReport {
    let mut waiters = Vec::new();
    let mut stages = Vec::new();
    let mut physical_http_cancelled = false;
    let mut cancelled_slots = 0usize;
    if let Ok(mut guard) = registry().lock() {
        for slot in guard.slots.values_mut() {
            if predicate(slot) {
                cancelled_slots += 1;
                stages.push(slot.stage);
                slot.cancelled = true;
                slot.cancel.cancel();
                waiters.push(slot.done.clone());
            }
        }
    }
    let deadline = Instant::now() + Duration::from_millis(CANCEL_WAIT_MS);
    for done in waiters {
        if let Ok(guard) = done.0.lock() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if !guard.finished && !remaining.is_zero() {
                if let Ok((completion, _)) =
                    done.1
                        .wait_timeout_while(guard, remaining, |completion| !completion.finished)
                {
                    physical_http_cancelled |= completion.finished && completion.physically_aborted;
                }
            } else {
                physical_http_cancelled |= guard.finished && guard.physically_aborted;
            }
        }
    }
    CancelReport {
        cancelled_slots,
        physical_http_cancelled,
        stages,
    }
}

pub fn public_state() -> Value {
    let Ok(guard) = registry().lock() else {
        return json!({
            "status": "http_state",
            "active_slots": 0,
            "max_slots": MAX_TRANSPORT_SLOTS,
            "slot_stages": [],
        });
    };
    let stages: Vec<TransportStage> = guard.slots.values().map(|slot| slot.stage).collect();
    json!({
        "status": "http_state",
        "active_slots": guard.slots.len(),
        "max_slots": MAX_TRANSPORT_SLOTS,
        "slot_stages": stages,
    })
}

#[cfg(test)]
type StageHook = Box<dyn Fn(TransportStage, &CancellationToken) + Send + Sync>;

#[cfg(test)]
static TEST_STAGE_HOOK: Mutex<Option<StageHook>> = Mutex::new(None);

#[cfg(test)]
pub(crate) fn set_test_stage_hook(hook: Option<StageHook>) {
    *TEST_STAGE_HOOK.lock().unwrap() = hook;
}

#[cfg(test)]
fn run_test_stage_hook(stage: TransportStage, cancel: &CancellationToken) {
    if let Ok(guard) = TEST_STAGE_HOOK.lock()
        && let Some(hook) = guard.as_ref()
    {
        hook(stage, cancel);
    }
}

#[cfg(test)]
static TEST_CONNECT_PENDING_HOOK: Mutex<Option<StageHook>> = Mutex::new(None);

#[cfg(test)]
fn run_test_connect_pending_hook(cancel: &CancellationToken) {
    if let Some(hook) = TEST_CONNECT_PENDING_HOOK.lock().unwrap().as_ref() {
        hook(TransportStage::Connect, cancel);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedEndpoint {
    host: String,
    host_header: String,
    port: u16,
    base_path: String,
    is_loopback: bool,
}

fn is_loopback_host(host: &str) -> bool {
    let stripped = host.trim_end_matches('.');
    stripped.eq_ignore_ascii_case("localhost")
        || stripped.to_ascii_lowercase().ends_with(".localhost")
        || stripped.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn parse_http_endpoint(
    raw_endpoint: &str,
    allow_insecure_remote: bool,
) -> Result<ParsedEndpoint, &'static str> {
    let trimmed = raw_endpoint.trim();
    if trimmed.is_empty()
        || trimmed.len() > 2048
        || trimmed
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
        || trimmed.contains('?')
        || trimmed.contains('#')
    {
        return Err("transport_failed");
    }
    let Some(rest) = trimmed.strip_prefix("http://") else {
        return Err("unsupported_scheme");
    };
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err("transport_failed");
    }
    let (host, explicit_port) = if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close_idx) = after_open.find(']') else {
            return Err("transport_failed");
        };
        let inner = &after_open[..close_idx];
        let ip: std::net::Ipv6Addr = inner.parse().map_err(|_| "transport_failed")?;
        let remainder = &after_open[close_idx + 1..];
        let port = if remainder.is_empty() {
            None
        } else if let Some(port_str) = remainder.strip_prefix(':') {
            let p: u16 = port_str.parse().map_err(|_| "transport_failed")?;
            if p == 0 {
                return Err("transport_failed");
            }
            Some(p)
        } else {
            return Err("transport_failed");
        };
        (ip.to_string(), port)
    } else if let Some(colon) = authority.find(':') {
        let host_part = &authority[..colon];
        let port_str = &authority[colon + 1..];
        if host_part.is_empty() || port_str.contains(':') {
            return Err("transport_failed");
        }
        let port: u16 = port_str.parse().map_err(|_| "transport_failed")?;
        if port == 0 {
            return Err("transport_failed");
        }
        (host_part.to_ascii_lowercase(), Some(port))
    } else {
        (authority.to_ascii_lowercase(), None)
    };
    if host.is_empty()
        || host
            .bytes()
            .any(|b| !b.is_ascii_alphanumeric() && !matches!(b, b'.' | b'-' | b':' | b'_'))
    {
        return Err("transport_failed");
    }
    let is_loopback = is_loopback_host(&host);
    if !is_loopback && !allow_insecure_remote {
        return Err("transport_failed");
    }
    let port = explicit_port.unwrap_or(80);
    let bracketed = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };
    let host_header = match explicit_port {
        Some(p) => format!("{bracketed}:{p}"),
        None => bracketed,
    };
    Ok(ParsedEndpoint {
        host,
        host_header,
        port,
        base_path: path.trim_end_matches('/').to_string(),
        is_loopback,
    })
}

fn header_safe(value: &str) -> bool {
    !value.is_empty() && !value.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0))
}

fn build_http_request(
    endpoint: &ParsedEndpoint,
    provider: Provider,
    api_key: Option<&str>,
    body_bytes: &[u8],
) -> Result<Vec<u8>, &'static str> {
    let suffix = match provider {
        Provider::Openai | Provider::OpenaiCompatible => "/chat/completions",
        Provider::OpenaiResponses => "/responses",
        Provider::Anthropic => "/v1/messages",
    };
    let request_path = if endpoint.base_path.ends_with(suffix) {
        endpoint.base_path.as_str()
    } else {
        ""
    };
    let owned_path;
    let path = if request_path.is_empty() {
        owned_path = format!("{}{suffix}", endpoint.base_path);
        owned_path.as_str()
    } else {
        request_path
    };
    if !header_safe(path) || !header_safe(&endpoint.host_header) {
        return Err("transport_failed");
    }
    let key = api_key.unwrap_or("");
    let requires_key = !matches!(provider, Provider::OpenaiCompatible);
    if requires_key && key.is_empty() {
        return Err("transport_failed");
    }
    if !key.is_empty() && !header_safe(key) {
        return Err("transport_failed");
    }

    let mut req = Vec::with_capacity(256 + body_bytes.len());
    req.extend_from_slice(
        format!(
            "POST {path} HTTP/1.1\r\nHost: {}\r\nAccept: application/json\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
            endpoint.host_header,
            body_bytes.len()
        )
        .as_bytes(),
    );
    match provider {
        Provider::Anthropic => {
            req.extend_from_slice(b"x-api-key: ");
            req.extend_from_slice(key.as_bytes());
            req.extend_from_slice(b"\r\nanthropic-version: 2023-06-01\r\n");
        }
        Provider::Openai | Provider::OpenaiCompatible | Provider::OpenaiResponses => {
            if !key.is_empty() {
                req.extend_from_slice(b"Authorization: Bearer ");
                req.extend_from_slice(key.as_bytes());
                req.extend_from_slice(b"\r\n");
            }
        }
    }
    req.extend_from_slice(b"\r\n");
    req.extend_from_slice(body_bytes);
    Ok(req)
}

#[derive(Debug, PartialEq, Eq)]
enum BodyFraming {
    ContentLength(usize),
    Chunked,
    CloseDelimited,
}

struct ParsedHeaders {
    status_code: u16,
    framing: BodyFraming,
    leftover: Vec<u8>,
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_headers(buf: &[u8]) -> Result<ParsedHeaders, &'static str> {
    let Some(end) = find_header_end(buf) else {
        return Err("transport_failed");
    };
    let head = std::str::from_utf8(&buf[..end]).map_err(|_| "transport_failed")?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or("transport_failed")?;
    let mut parts = status_line.split_whitespace();
    let version = parts.next().ok_or("transport_failed")?;
    if !version.starts_with("HTTP/1.") {
        return Err("transport_failed");
    }
    let code_str = parts.next().ok_or("transport_failed")?;
    if code_str.len() != 3 || !code_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err("transport_failed");
    }
    let status_code: u16 = code_str.parse().map_err(|_| "transport_failed")?;
    if !(100..=599).contains(&status_code) {
        return Err("transport_failed");
    }

    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err("transport_failed");
        };
        let name_lower = name.trim().to_ascii_lowercase();
        let value = value.trim();
        if name_lower == "content-length" {
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err("transport_failed");
            }
            let parsed: usize = value.parse().map_err(|_| "response_too_large")?;
            if let Some(prev) = content_length
                && prev != parsed
            {
                return Err("transport_failed");
            }
            content_length = Some(parsed);
        } else if name_lower == "transfer-encoding" {
            let lower = value.to_ascii_lowercase();
            let tokens: Vec<&str> = lower
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if tokens.as_slice() == ["chunked"] {
                chunked = true;
            } else if !tokens.is_empty() {
                return Err("transport_failed");
            }
        }
    }
    if chunked && content_length.is_some() {
        return Err("transport_failed");
    }
    let framing = if chunked {
        BodyFraming::Chunked
    } else if let Some(len) = content_length {
        if len > MAX_RESPONSE_BYTES {
            return Err("response_too_large");
        }
        BodyFraming::ContentLength(len)
    } else {
        BodyFraming::CloseDelimited
    };
    Ok(ParsedHeaders {
        status_code,
        framing,
        leftover: buf[end + 4..].to_vec(),
    })
}

enum StageOutcome<T> {
    Ok(T),
    Err(&'static str),
    Cancelled,
    Timeout,
}

async fn read_next_chunk(
    stream: &mut TcpStream,
    buf: &mut [u8],
    cancel: &CancellationToken,
    deadline: tokio::time::Instant,
) -> StageOutcome<usize> {
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return StageOutcome::Cancelled,
            _ = tokio::time::sleep_until(deadline) => return StageOutcome::Timeout,
            res = stream.read(buf) => match res {
                Ok(n) => return StageOutcome::Ok(n),
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return StageOutcome::Err("transport_failed"),
            }
        }
    }
}

async fn write_all_cancellable(
    stream: &mut TcpStream,
    bytes: &[u8],
    cancel: &CancellationToken,
    deadline: tokio::time::Instant,
) -> StageOutcome<()> {
    let mut offset = 0usize;
    while offset < bytes.len() {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return StageOutcome::Cancelled,
            _ = tokio::time::sleep_until(deadline) => return StageOutcome::Timeout,
            res = stream.write(&bytes[offset..]) => match res {
                Ok(0) => return StageOutcome::Err("transport_failed"),
                Ok(n) => offset += n,
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return StageOutcome::Err("transport_failed"),
            }
        }
    }
    tokio::select! {
        biased;
        _ = cancel.cancelled() => StageOutcome::Cancelled,
        _ = tokio::time::sleep_until(deadline) => StageOutcome::Timeout,
        res = stream.flush() => match res {
            Ok(()) => StageOutcome::Ok(()),
            Err(_) => StageOutcome::Err("transport_failed"),
        }
    }
}

async fn read_headers_cancellable(
    stream: &mut TcpStream,
    cancel: &CancellationToken,
    deadline: tokio::time::Instant,
) -> StageOutcome<ParsedHeaders> {
    let mut buf = Vec::with_capacity(4096);
    let mut scratch = [0u8; 4096];
    for _ in 0..MAX_READ_CALLS {
        match read_next_chunk(stream, &mut scratch, cancel, deadline).await {
            StageOutcome::Ok(0) => return StageOutcome::Err("transport_failed"),
            StageOutcome::Ok(n) => {
                if buf.len() + n > MAX_HEADER_BYTES {
                    return StageOutcome::Err("transport_failed");
                }
                buf.extend_from_slice(&scratch[..n]);
                if find_header_end(&buf).is_some() {
                    return match parse_headers(&buf) {
                        Ok(parsed) => StageOutcome::Ok(parsed),
                        Err(code) => StageOutcome::Err(code),
                    };
                }
            }
            StageOutcome::Err(code) => return StageOutcome::Err(code),
            StageOutcome::Cancelled => return StageOutcome::Cancelled,
            StageOutcome::Timeout => return StageOutcome::Timeout,
        }
    }
    StageOutcome::Err("response_read_limit")
}

async fn read_body_content_length(
    stream: &mut TcpStream,
    expected: usize,
    leftover: Vec<u8>,
    cancel: &CancellationToken,
    deadline: tokio::time::Instant,
) -> StageOutcome<Vec<u8>> {
    if leftover.len() >= expected {
        return StageOutcome::Ok(leftover[..expected].to_vec());
    }
    let mut body = Vec::with_capacity(expected);
    body.extend_from_slice(&leftover);
    let mut scratch = vec![0u8; READ_CHUNK_BYTES];
    for _ in 0..MAX_READ_CALLS {
        if body.len() >= expected {
            return StageOutcome::Ok(body);
        }
        let want = (expected - body.len()).min(scratch.len());
        match read_next_chunk(stream, &mut scratch[..want], cancel, deadline).await {
            StageOutcome::Ok(0) => return StageOutcome::Err("transport_failed"),
            StageOutcome::Ok(n) => body.extend_from_slice(&scratch[..n]),
            StageOutcome::Err(code) => return StageOutcome::Err(code),
            StageOutcome::Cancelled => return StageOutcome::Cancelled,
            StageOutcome::Timeout => return StageOutcome::Timeout,
        }
    }
    if body.len() >= expected {
        StageOutcome::Ok(body)
    } else {
        StageOutcome::Err("response_read_limit")
    }
}

async fn read_body_close_delimited(
    stream: &mut TcpStream,
    leftover: Vec<u8>,
    cancel: &CancellationToken,
    deadline: tokio::time::Instant,
) -> StageOutcome<Vec<u8>> {
    if leftover.len() > MAX_RESPONSE_BYTES {
        return StageOutcome::Err("response_too_large");
    }
    let mut body = leftover;
    let mut scratch = vec![0u8; READ_CHUNK_BYTES];
    for _ in 0..MAX_READ_CALLS {
        let cap = (MAX_RESPONSE_BYTES + 1 - body.len()).min(scratch.len());
        match read_next_chunk(stream, &mut scratch[..cap], cancel, deadline).await {
            StageOutcome::Ok(0) => return StageOutcome::Ok(body),
            StageOutcome::Ok(n) => {
                if body.len() + n > MAX_RESPONSE_BYTES {
                    return StageOutcome::Err("response_too_large");
                }
                body.extend_from_slice(&scratch[..n]);
            }
            StageOutcome::Err(code) => return StageOutcome::Err(code),
            StageOutcome::Cancelled => return StageOutcome::Cancelled,
            StageOutcome::Timeout => return StageOutcome::Timeout,
        }
    }
    StageOutcome::Err("response_read_limit")
}

async fn read_body_chunked(
    stream: &mut TcpStream,
    leftover: Vec<u8>,
    cancel: &CancellationToken,
    deadline: tokio::time::Instant,
) -> StageOutcome<Vec<u8>> {
    let mut pending = leftover;
    let mut body = Vec::new();
    let mut scratch = vec![0u8; READ_CHUNK_BYTES];
    let mut reads = 0usize;

    macro_rules! fill_more {
        () => {{
            if reads >= MAX_READ_CALLS {
                return StageOutcome::Err("response_read_limit");
            }
            reads += 1;
            match read_next_chunk(stream, &mut scratch, cancel, deadline).await {
                StageOutcome::Ok(0) => return StageOutcome::Err("transport_failed"),
                StageOutcome::Ok(n) => pending.extend_from_slice(&scratch[..n]),
                StageOutcome::Err(code) => return StageOutcome::Err(code),
                StageOutcome::Cancelled => return StageOutcome::Cancelled,
                StageOutcome::Timeout => return StageOutcome::Timeout,
            }
        }};
    }

    loop {
        let line_end = loop {
            if let Some(pos) = pending.windows(2).position(|w| w == b"\r\n") {
                break pos;
            }
            if pending.len() > 256 {
                return StageOutcome::Err("transport_failed");
            }
            fill_more!();
        };
        let line = match std::str::from_utf8(&pending[..line_end]) {
            Ok(text) => text,
            Err(_) => return StageOutcome::Err("transport_failed"),
        };
        let size_hex = line.split(';').next().unwrap_or("").trim();
        if size_hex.is_empty() || size_hex.len() > 16 {
            return StageOutcome::Err("transport_failed");
        }
        let Ok(chunk_len) = usize::from_str_radix(size_hex, 16) else {
            return StageOutcome::Err("transport_failed");
        };
        pending.drain(..line_end + 2);
        if chunk_len == 0 {
            loop {
                if pending.starts_with(b"\r\n") {
                    return StageOutcome::Ok(body);
                }
                if let Some(pos) = pending.windows(4).position(|w| w == b"\r\n\r\n") {
                    let _ = pos;
                    return StageOutcome::Ok(body);
                }
                if pending.len() > MAX_HEADER_BYTES {
                    return StageOutcome::Err("transport_failed");
                }
                fill_more!();
            }
        }
        if body.len().saturating_add(chunk_len) > MAX_RESPONSE_BYTES {
            return StageOutcome::Err("response_too_large");
        }
        while pending.len() < chunk_len + 2 {
            fill_more!();
        }
        if &pending[chunk_len..chunk_len + 2] != b"\r\n" {
            return StageOutcome::Err("transport_failed");
        }
        body.extend_from_slice(&pending[..chunk_len]);
        pending.drain(..chunk_len + 2);
    }
}

pub struct PreparedWireRequest {
    conversation: u64,
    token: Option<Token>,
    endpoint: ParsedEndpoint,
    wire_request: Vec<u8>,
    timeout_ms: u64,
    allow_insecure_remote: bool,
}

pub struct TransportSlot {
    guard: SlotGuard,
    cancel: CancellationToken,
}

impl TransportSlot {
    pub fn acquire(conversation: u64, token: Option<Token>) -> Option<Self> {
        let (guard, cancel) = SlotGuard::acquire(conversation, token)?;
        Some(Self { guard, cancel })
    }
}

pub fn prepare_turn(req: &HttpTurnRequest) -> Result<PreparedWireRequest, HttpTurnOutcome> {
    let token = req.token.clone();
    if !(1..=MAX_TIMEOUT_MS).contains(&req.timeout_ms) {
        return Err(HttpTurnOutcome::fail(
            token,
            "invalid_timeout",
            None,
            false,
            TransportStage::Preflight,
        ));
    }
    if req.binding.validate().is_err() {
        return Err(HttpTurnOutcome::fail(
            token,
            "request_scope_changed",
            None,
            false,
            TransportStage::Preflight,
        ));
    }
    let Some(body_obj) = req.body.as_object() else {
        return Err(HttpTurnOutcome::fail(
            token,
            "invalid_ready",
            None,
            false,
            TransportStage::Preflight,
        ));
    };
    if body_obj
        .get("stream")
        .is_some_and(|v| v != &Value::Bool(false))
    {
        return Err(HttpTurnOutcome::fail(
            token,
            "invalid_ready",
            None,
            false,
            TransportStage::Preflight,
        ));
    }
    let Ok(body_bytes) = serde_json::to_vec(&req.body) else {
        return Err(HttpTurnOutcome::fail(
            token,
            "invalid_body",
            None,
            false,
            TransportStage::Preflight,
        ));
    };
    if body_bytes.len() > MAX_REQUEST_BYTES {
        return Err(HttpTurnOutcome::fail(
            token,
            "request_too_large",
            None,
            false,
            TransportStage::Preflight,
        ));
    }
    let endpoint = parse_http_endpoint(
        &req.binding.config.endpoint,
        req.binding.config.allow_insecure_remote,
    )
    .map_err(|code| {
        HttpTurnOutcome::fail(token.clone(), code, None, false, TransportStage::Preflight)
    })?;
    let wire_request = build_http_request(
        &endpoint,
        req.binding.config.provider_id,
        req.api_key.as_deref(),
        &body_bytes,
    )
    .map_err(|code| {
        HttpTurnOutcome::fail(token.clone(), code, None, false, TransportStage::Preflight)
    })?;
    Ok(PreparedWireRequest {
        conversation: req.conversation,
        token,
        endpoint,
        wire_request,
        timeout_ms: req.timeout_ms,
        allow_insecure_remote: req.binding.config.allow_insecure_remote,
    })
}

pub fn send_turn(req: HttpTurnRequest) -> HttpTurnOutcome {
    let prepared = match prepare_turn(&req) {
        Ok(prepared) => prepared,
        Err(outcome) => return outcome,
    };
    let Some(slot) = TransportSlot::acquire(prepared.conversation, prepared.token.clone()) else {
        return HttpTurnOutcome::fail(
            prepared.token,
            "transport_busy",
            None,
            false,
            TransportStage::Preflight,
        );
    };
    send_prepared_with_slot(prepared, slot)
}

pub fn send_prepared_with_slot(
    prepared: PreparedWireRequest,
    transport_slot: TransportSlot,
) -> HttpTurnOutcome {
    let PreparedWireRequest {
        conversation: _,
        token,
        endpoint,
        wire_request,
        timeout_ms,
        allow_insecure_remote,
    } = prepared;
    let TransportSlot {
        guard: slot,
        cancel,
    } = transport_slot;

    let Ok(rt) = Builder::new_current_thread().enable_all().build() else {
        return HttpTurnOutcome::fail(
            token,
            "transport_failed",
            None,
            false,
            TransportStage::Cleanup,
        );
    };

    let deadline_std = Instant::now() + Duration::from_millis(timeout_ms);
    let outcome = rt.block_on(async {
        let deadline = tokio::time::Instant::from_std(deadline_std);

        // Stage: Dns
        if let Err(stage) = slot.transition(TransportStage::Dns) {
            return HttpTurnOutcome::fail(token.clone(), "cancelled", None, false, stage);
        }
        #[cfg(test)]
        run_test_stage_hook(TransportStage::Dns, &cancel);

        let addrs: Vec<SocketAddr> = if let Ok(ip) = endpoint.host.parse::<IpAddr>() {
            vec![SocketAddr::new(ip, endpoint.port)]
        } else {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    return HttpTurnOutcome::fail(token.clone(), "cancelled", None, false, TransportStage::Dns);
                }
                _ = tokio::time::sleep_until(deadline) => {
                    return HttpTurnOutcome::fail(token.clone(), "timeout", None, false, TransportStage::Dns);
                }
                res = tokio::net::lookup_host((endpoint.host.as_str(), endpoint.port)) => {
                    match res {
                        Ok(iter) => iter.collect(),
                        Err(_) => {
                            return HttpTurnOutcome::fail(token.clone(), "transport_failed", None, false, TransportStage::Dns);
                        }
                    }
                }
            }
        };

        if addrs.is_empty()
            || (!allow_insecure_remote
                && !endpoint.is_loopback
                && addrs.iter().any(|a| !a.ip().is_loopback()))
            || (endpoint.is_loopback && addrs.iter().any(|a| !a.ip().is_loopback()))
        {
            return HttpTurnOutcome::fail(
                token.clone(),
                "transport_failed",
                None,
                false,
                TransportStage::Dns,
            );
        }

        // Stage: Connect
        if let Err(stage) = slot.transition(TransportStage::Connect) {
            return HttpTurnOutcome::fail(token.clone(), "cancelled", None, false, stage);
        }
        #[cfg(test)]
        run_test_stage_hook(TransportStage::Connect, &cancel);

        let mut connected: Option<TcpStream> = None;
        for addr in &addrs {
            let attempt = {
                let future = TcpStream::connect(*addr);
                tokio::pin!(future);
                tokio::select! {
                biased;
                _ = cancel.cancelled() => StageOutcome::Cancelled,
                _ = tokio::time::sleep_until(deadline) => StageOutcome::Timeout,
                res = poll_fn(|cx| slot.poll_connect(future.as_mut(), cx)) => {
                    match res {
                        Ok(stream) => StageOutcome::Ok(stream),
                        Err(_) => StageOutcome::Err("transport_failed"),
                    }
                }
                }
            }; // The real connect future/socket is dropped BEFORE recording an abort.
            match attempt {
                StageOutcome::Cancelled => {
                    let (physical, stage) = slot.finish_stage();
                    return HttpTurnOutcome::fail(token.clone(), "cancelled", None, physical, stage);
                }
                StageOutcome::Timeout => {
                    let (physical, stage) = slot.mark_timeout_abort();
                    return HttpTurnOutcome::fail(token.clone(), "timeout", None, physical, stage);
                }
                StageOutcome::Ok(stream) => {
                    connected = Some(stream);
                    break;
                }
                StageOutcome::Err(_) => {}
            }
        }
        let Some(mut stream) = connected else {
            return HttpTurnOutcome::fail(
                token.clone(),
                "transport_failed",
                None,
                false,
                TransportStage::Connect,
            );
        };

        // Stage: Headers
        if let Err(stage) = slot.transition(TransportStage::Headers) {
            drop(stream);
            let (physical, _) = slot.finish_stage();
            return HttpTurnOutcome::fail(token.clone(), "cancelled", None, physical, stage);
        }
        #[cfg(test)]
        run_test_stage_hook(TransportStage::Headers, &cancel);

        match write_all_cancellable(&mut stream, &wire_request, &cancel, deadline).await {
            StageOutcome::Ok(()) => {}
            StageOutcome::Cancelled => {
                drop(stream);
                let (_physical, stage) = slot.finish_stage();
                return HttpTurnOutcome::fail(token.clone(), "cancelled", None, true, stage);
            }
            StageOutcome::Timeout => {
                drop(stream);
                let (physical, stage) = slot.mark_timeout_abort();
                return HttpTurnOutcome::fail(token.clone(), "timeout", None, physical, stage);
            }
            StageOutcome::Err(code) => {
                drop(stream);
                return HttpTurnOutcome::fail(
                    token.clone(),
                    code,
                    None,
                    false,
                    TransportStage::Headers,
                );
            }
        }

        let headers = match read_headers_cancellable(&mut stream, &cancel, deadline).await {
            StageOutcome::Ok(h) => h,
            StageOutcome::Cancelled => {
                drop(stream);
                let (_physical, stage) = slot.finish_stage();
                return HttpTurnOutcome::fail(token.clone(), "cancelled", None, true, stage);
            }
            StageOutcome::Timeout => {
                drop(stream);
                let (physical, stage) = slot.mark_timeout_abort();
                return HttpTurnOutcome::fail(token.clone(), "timeout", None, physical, stage);
            }
            StageOutcome::Err(code) => {
                drop(stream);
                return HttpTurnOutcome::fail(
                    token.clone(),
                    code,
                    None,
                    false,
                    TransportStage::Headers,
                );
            }
        };

        // Never follow redirects (3xx) or read non-2xx error bodies.
        if !(200..=299).contains(&headers.status_code) {
            drop(stream);
            return HttpTurnOutcome::fail(
                token.clone(),
                "http_error",
                Some(headers.status_code),
                false,
                TransportStage::Headers,
            );
        }

        // Stage: Body
        if let Err(stage) = slot.transition(TransportStage::Body) {
            drop(stream);
            let (physical, _) = slot.finish_stage();
            return HttpTurnOutcome::fail(token.clone(), "cancelled", None, physical, stage);
        }
        #[cfg(test)]
        run_test_stage_hook(TransportStage::Body, &cancel);

        let body_res = match headers.framing {
            BodyFraming::ContentLength(len) => {
                read_body_content_length(&mut stream, len, headers.leftover, &cancel, deadline)
                    .await
            }
            BodyFraming::Chunked => {
                read_body_chunked(&mut stream, headers.leftover, &cancel, deadline).await
            }
            BodyFraming::CloseDelimited => {
                read_body_close_delimited(&mut stream, headers.leftover, &cancel, deadline).await
            }
        };

        let raw_bytes = match body_res {
            StageOutcome::Ok(bytes) => bytes,
            StageOutcome::Cancelled => {
                drop(stream);
                let (_physical, stage) = slot.finish_stage();
                return HttpTurnOutcome::fail(token.clone(), "cancelled", None, true, stage);
            }
            StageOutcome::Timeout => {
                drop(stream);
                let (physical, stage) = slot.mark_timeout_abort();
                return HttpTurnOutcome::fail(token.clone(), "timeout", None, physical, stage);
            }
            StageOutcome::Err(code) => {
                drop(stream);
                return HttpTurnOutcome::fail(token.clone(), code, None, false, TransportStage::Body);
            }
        };

        // Stage: Cleanup
        if let Err(stage) = slot.transition(TransportStage::Cleanup) {
            drop(stream);
            return HttpTurnOutcome::fail(
                token.clone(),
                "cancelled",
                None,
                slot.finish_stage().0,
                stage,
            );
        }
        drop(stream);

        match String::from_utf8(raw_bytes) {
            Ok(text) => HttpTurnOutcome::ok(token.clone(), text, headers.status_code),
            Err(_) => {
                HttpTurnOutcome::fail(token.clone(), "invalid_utf8", None, false, TransportStage::Cleanup)
            }
        }
    });

    // Never block on orphaned blocking DNS threads if cancelled/timed out.
    rt.shutdown_background();
    drop(slot);
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::Config;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::mpsc,
    };

    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    fn test_binding(
        endpoint: String,
        provider_id: Provider,
        allow_insecure_remote: bool,
    ) -> Binding {
        Binding {
            config: Config {
                provider_id,
                model: "fixture-model".into(),
                endpoint,
                credential_env: "TEST_KEY".into(),
                allow_insecure_remote,
                include_selection: false,
            },
            document_context: "doc".into(),
            allow_reads: false,
        }
    }

    fn test_token(conversation: u64, request: u64) -> Token {
        Token {
            conversation,
            generation: 1,
            request,
        }
    }

    fn test_req(
        conversation: u64,
        endpoint: String,
        provider_id: Provider,
        api_key: Option<&str>,
        timeout_ms: u64,
    ) -> HttpTurnRequest {
        HttpTurnRequest {
            conversation,
            token: Some(test_token(conversation, 1)),
            binding: test_binding(endpoint, provider_id, false),
            body: json!({"model": "fixture-model", "messages": [], "stream": false}),
            timeout_ms,
            api_key: api_key.map(str::to_string),
        }
    }

    #[test]
    fn rejects_non_http_credentials_query_fragment_and_insecure_remote() {
        let _guard = TEST_SERIAL.lock().unwrap();
        for url in [
            "https://127.0.0.1:8080/v1",
            "http://user:secret@127.0.0.1:8080/v1",
            "http://127.0.0.1:8080/v1?x=1",
            "http://127.0.0.1:8080/v1#frag",
            "http://example.com/v1",
            "http://127.0.0.1:0/v1",
        ] {
            let out = send_turn(test_req(
                10,
                url.into(),
                Provider::OpenaiCompatible,
                None,
                2000,
            ));
            assert!(out.failure.is_some(), "expected failure for {url}");
            assert!(!out.physical_http_cancelled);
            assert_eq!(out.stage, TransportStage::Preflight);
        }
    }

    #[test]
    fn refuses_redirects_without_following_or_leaking_credentials() {
        let _guard = TEST_SERIAL.lock().unwrap();
        let target_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let target_addr = target_listener.local_addr().unwrap();
        let (target_tx, target_rx) = mpsc::channel();
        target_listener.set_nonblocking(true).unwrap();

        let redirect_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let redirect_addr = redirect_listener.local_addr().unwrap();
        let secret = "sk-canary-redirect-secret";

        let server = std::thread::spawn(move || {
            for code in [301, 302, 307, 308] {
                let (mut sock, _) = redirect_listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).unwrap();
                let req_text = String::from_utf8_lossy(&buf[..n]);
                assert!(req_text.contains(secret));
                let resp = format!(
                    "HTTP/1.1 {code} Redirect\r\nLocation: http://{target_addr}/collect\r\nContent-Length: 12\r\n\r\n{secret}"
                );
                let _ = sock.write_all(resp.as_bytes());
                if target_listener.accept().is_ok() {
                    let _ = target_tx.send(());
                }
            }
        });

        for code in [301u16, 302, 307, 308] {
            let out = send_turn(test_req(
                20,
                format!("http://{redirect_addr}/v1"),
                Provider::Openai,
                Some(secret),
                2000,
            ));
            assert_eq!(out.failure, Some("http_error"));
            assert_eq!(out.http_status, Some(code));
            assert!(out.raw.is_none());
            assert!(!out.physical_http_cancelled);
            assert!(!format!("{out:?}").contains(secret));
        }
        server.join().unwrap();
        assert!(target_rx.try_recv().is_err(), "redirect target contacted");
    }

    #[test]
    fn physical_cancel_during_headers_and_body_frees_slot_immediately() {
        let _guard = TEST_SERIAL.lock().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (arrived_tx, arrived_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (server_err_tx, server_err_rx) = mpsc::channel();

        let server = std::thread::spawn(move || {
            let mut held = Vec::new();
            for i in 0..2 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf);
                if i == 1 {
                    // Second connection sends headers + partial body, then stalls.
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 500\r\n\r\n{\"partial\":");
                    let _ = sock.flush();
                }
                arrived_tx.send(i).unwrap();
                held.push(sock);
            }
            // Wait until test confirms slots were released and a 3rd request completed.
            release_rx.recv().unwrap();
            for mut sock in held {
                sock.set_read_timeout(Some(Duration::from_millis(500)))
                    .unwrap();
                let mut tmp = [0u8; 16];
                let peer_closed = match sock.read(&mut tmp) {
                    Ok(0) => true,
                    Ok(_) => false,
                    Err(e) => !matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
                };
                server_err_tx.send(peer_closed).unwrap();
            }
        });

        let fast_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let fast_addr = fast_listener.local_addr().unwrap();
        let fast_server = std::thread::spawn(move || {
            let (mut sock, _) = fast_listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf);
            let body = r#"{"choices":[{"message":{"content":"ok"}}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).unwrap();
        });

        let w1 = std::thread::spawn(move || {
            send_turn(test_req(
                101,
                format!("http://{addr}/v1"),
                Provider::OpenaiCompatible,
                None,
                30_000,
            ))
        });
        assert_eq!(arrived_rx.recv_timeout(Duration::from_secs(2)).unwrap(), 0);

        let w2 = std::thread::spawn(move || {
            send_turn(test_req(
                102,
                format!("http://{addr}/v1"),
                Provider::OpenaiCompatible,
                None,
                30_000,
            ))
        });
        assert_eq!(arrived_rx.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
        // Give w2 a moment to transition into Body stage after receiving headers.
        std::thread::sleep(Duration::from_millis(30));

        let busy = send_turn(test_req(
            103,
            format!("http://{fast_addr}/v1"),
            Provider::OpenaiCompatible,
            None,
            2000,
        ));
        assert_eq!(busy.failure, Some("transport_busy"));
        assert!(!busy.physical_http_cancelled);

        // Cancel w1 (Headers) and w2 (Body): both must physically abort and free slots immediately.
        let c1 = cancel_conversation(101);
        assert_eq!(c1.cancelled_slots, 1);
        assert!(c1.physical_http_cancelled);
        assert_eq!(c1.stages, vec![TransportStage::Headers]);

        let c2 = cancel_conversation(102);
        assert_eq!(c2.cancelled_slots, 1);
        assert!(c2.physical_http_cancelled);
        assert_eq!(c2.stages, vec![TransportStage::Body]);

        // Slot must be free IMMEDIATELY even though `server` has NOT released `held` sockets!
        let immediate = send_turn(test_req(
            104,
            format!("http://{fast_addr}/v1"),
            Provider::OpenaiCompatible,
            None,
            2000,
        ));
        assert_eq!(immediate.failure, None);
        assert!(immediate.raw.as_deref().unwrap().contains("ok"));
        assert!(!immediate.physical_http_cancelled);

        let r1 = w1.join().unwrap();
        let r2 = w2.join().unwrap();
        assert_eq!(r1.failure, Some("cancelled"));
        assert!(r1.physical_http_cancelled);
        assert_eq!(r2.failure, Some("cancelled"));
        assert!(r2.physical_http_cancelled);
        assert!(r2.raw.is_none());

        release_tx.send(()).unwrap();
        server.join().unwrap();
        fast_server.join().unwrap();
        assert!(server_err_rx.recv().unwrap());
        assert!(server_err_rx.recv().unwrap());
    }

    #[test]
    fn stage_hook_verifies_dns_and_connect_cancel_truthfulness() {
        let _guard = TEST_SERIAL.lock().unwrap();
        // Cancel during Dns -> physical_http_cancelled must be false (no socket created yet).
        let (dns_tx, dns_rx) = mpsc::channel();
        set_test_stage_hook(Some(Box::new(move |stage, cancel| {
            if stage == TransportStage::Dns {
                let tx = dns_tx.clone();
                std::thread::spawn(move || {
                    let report = cancel_conversation(201);
                    let _ = tx.send(report);
                });
                while !cancel.is_cancelled() {
                    std::thread::yield_now();
                }
            }
        })));
        let dns_out = send_turn(test_req(
            201,
            "http://127.0.0.1:9/v1".into(),
            Provider::OpenaiCompatible,
            None,
            5000,
        ));
        set_test_stage_hook(None);
        let dns_report = dns_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(!dns_report.physical_http_cancelled);
        assert_eq!(dns_report.stages, vec![TransportStage::Dns]);
        assert_eq!(dns_out.failure, Some("cancelled"));
        assert!(!dns_out.physical_http_cancelled);
        assert_eq!(dns_out.stage, TransportStage::Dns);

        // Pre-poll Connect cancellation creates no socket and must report false.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (conn_tx, conn_rx) = mpsc::channel();
        set_test_stage_hook(Some(Box::new(move |stage, cancel| {
            if stage == TransportStage::Connect {
                let tx = conn_tx.clone();
                std::thread::spawn(move || {
                    let report = cancel_conversation(202);
                    let _ = tx.send(report);
                });
                while !cancel.is_cancelled() {
                    std::thread::yield_now();
                }
            }
        })));
        let conn_out = send_turn(test_req(
            202,
            format!("http://{addr}/v1"),
            Provider::OpenaiCompatible,
            None,
            5000,
        ));
        set_test_stage_hook(None);
        drop(listener);
        let conn_report = conn_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(!conn_report.physical_http_cancelled);
        assert_eq!(conn_report.stages, vec![TransportStage::Connect]);
        assert_eq!(conn_out.failure, Some("cancelled"));
        assert!(!conn_out.physical_http_cancelled);
        assert_eq!(conn_out.stage, TransportStage::Connect);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn real_pending_loopback_connect_requires_poll_and_completed_drop_ack() {
        let _guard = TEST_SERIAL.lock().unwrap();
        for delay_ack in [false, true] {
            // Linux listen(0) admits one queued connection. Fill it without accept(),
            // so the transport's next real connect remains pending, not a fake future.
            let rt = Builder::new_current_thread().enable_all().build().unwrap();
            let listener = rt.block_on(async {
                let socket = tokio::net::TcpSocket::new_v4().unwrap();
                socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
                socket.listen(0).unwrap().into_std().unwrap()
            });
            let addr = listener.local_addr().unwrap();
            let filler =
                std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(1)).unwrap();
            let (polled_tx, polled_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let release_rx = Mutex::new(release_rx);
            *TEST_CONNECT_PENDING_HOOK.lock().unwrap() = Some(Box::new(move |_, cancel| {
                polled_tx.send(()).unwrap();
                let deadline = Instant::now() + Duration::from_secs(2);
                while !cancel.is_cancelled() && Instant::now() < deadline {
                    std::thread::yield_now();
                }
                assert!(
                    cancel.is_cancelled(),
                    "real pending connect was not cancelled"
                );
                if delay_ack {
                    release_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(2))
                        .unwrap();
                }
            }));
            let worker = std::thread::spawn(move || {
                send_turn(test_req(
                    203,
                    format!("http://{addr}/v1"),
                    Provider::OpenaiCompatible,
                    None,
                    5000,
                ))
            });
            polled_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            // Independent Linux kernel witness, not our own stage/boolean:
            // the queued listener forces this transport socket into SYN_SENT.
            let remote = format!("0100007F:{:04X}", addr.port());
            let pending_in_kernel = || {
                std::fs::read_to_string("/proc/net/tcp")
                    .unwrap()
                    .lines()
                    .skip(1)
                    .any(|line| {
                        let fields: Vec<_> = line.split_whitespace().collect();
                        fields.get(2) == Some(&remote.as_str()) && fields.get(3) == Some(&"02")
                    })
            };
            assert!(
                pending_in_kernel(),
                "no real SYN_SENT socket before cancellation"
            );
            {
                let reg = registry().lock().unwrap();
                let slot = reg
                    .slots
                    .values()
                    .find(|slot| slot.conversation == 203)
                    .unwrap();
                assert_eq!(slot.stage, TransportStage::Connect);
                assert!(
                    slot.socket_live,
                    "only a real polled future may witness a socket"
                );
                assert!(
                    !slot.physically_aborted,
                    "pending is not yet an acknowledged abort"
                );
            }
            let report = cancel_conversation(203);
            assert_eq!(
                report.physical_http_cancelled, !delay_ack,
                "cancellation intent without completed socket drop is not physical evidence"
            );
            if delay_ack {
                assert!(
                    pending_in_kernel(),
                    "delayed worker unexpectedly dropped socket"
                );
                release_tx.send(()).unwrap();
            }
            let out = worker.join().unwrap();
            assert!(
                !pending_in_kernel(),
                "pending OS socket survived worker cleanup"
            );
            *TEST_CONNECT_PENDING_HOOK.lock().unwrap() = None;
            assert_eq!(report.stages, vec![TransportStage::Connect]);
            assert_eq!(out.failure, Some("cancelled"));
            assert!(out.physical_http_cancelled);
            assert!(out.raw.is_none());
            assert_eq!(public_state()["active_slots"], 0);
            drop(filler);
            drop(listener);
        }
    }

    #[test]
    fn chunked_split_utf8_and_oversized_response_bounds() {
        let _guard = TEST_SERIAL.lock().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let server = std::thread::spawn(move || {
            // 1. Chunked split UTF-8 snowman (\xe2\x98\x83) across chunks.
            let (mut s1, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s1.read(&mut buf);
            s1.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\n\xe2\r\n1\r\n\x98\r\n1\r\n\x83\r\n0\r\n\r\n",
            )
            .unwrap();

            // 2. Oversized Content-Length refused before body download.
            let (mut s2, _) = listener.accept().unwrap();
            let _ = s2.read(&mut buf);
            let too_big = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                MAX_RESPONSE_BYTES + 1
            );
            let _ = s2.write_all(too_big.as_bytes());
        });

        let ok = send_turn(test_req(
            301,
            format!("http://{addr}/v1"),
            Provider::OpenaiCompatible,
            None,
            2000,
        ));
        assert_eq!(ok.failure, None);
        assert_eq!(ok.raw.as_deref(), Some("\u{2603}"));

        let big = send_turn(test_req(
            302,
            format!("http://{addr}/v1"),
            Provider::OpenaiCompatible,
            None,
            2000,
        ));
        assert_eq!(big.failure, Some("response_too_large"));
        assert!(!big.physical_http_cancelled);
        server.join().unwrap();
    }
}
